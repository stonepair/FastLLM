# FastLLM Docker Compose 部署

以下命令均在仓库根目录运行。先运行 `make docker` 构建本机的 `fastllm:latest`，或者先拉取已发布的镜像，再把 `FASTLLM_IMAGE` 设为该标签。

| 配置 | 用途 |
| --- | --- |
| [`compose.yaml`](../../compose.yaml) | 根目录默认入口，引用 PostgreSQL + Redis 配置 |
| [`compose.postgres.yaml`](compose.postgres.yaml) | PostgreSQL 业务库和 Redis 共享运行状态 |
| [`compose.sqlite.yaml`](compose.sqlite.yaml) | 精简单机，只有网关和 SQLite 数据卷 |
| [`compose.mysql.yaml`](compose.mysql.yaml) | MySQL 业务库和 Redis 共享运行状态 |
| [`compose.logs-postgres.yaml`](compose.logs-postgres.yaml) | 叠加到 PostgreSQL 或 MySQL 部署，增加独立 PostgreSQL 日志库 |
| [`compose.logs-clickhouse.yaml`](compose.logs-clickhouse.yaml) | 叠加到 PostgreSQL 或 MySQL 部署，增加独立 ClickHouse 日志库 |
| [`compose.nginx.yaml`](compose.nginx.yaml) | 叠加到基础部署，由 Nginx 统一接收 HTTP 流量 |

## 默认部署

首次部署时复制 `deploy/compose/.env.example` 为根目录的 `.env`，并将文件权限设为 `600`。用 `openssl rand -hex 24` 生成 `FASTLLM_DB_PASSWORD`，用 `docker run --rm fastllm:latest keygen` 生成 `FASTLLM_SECRET_KEY`，再把结果填入 `.env`。使用其他镜像时，生成主密钥的命令也使用对应标签。数据库密码使用十六进制字符串，便于直接嵌入连接 URL。已有 `deploy/compose/.env` 的部署可将它移到根目录，继续使用原密码、主密钥和数据卷。

```sh
docker compose up -d
curl -fsS --retry 15 --retry-all-errors --retry-delay 1 http://127.0.0.1:8080/readyz
```

Compose 会等待 PostgreSQL 就绪并完成迁移，再启动网关。默认监听宿主机的 `127.0.0.1:8080`，可用 `FASTLLM_BIND_ADDRESS` 和 `FASTLLM_PORT` 调整。同一台机器同时运行多个配置时，为各网关指定不同的端口。数据库和 Redis 通过 Compose 网络访问。网关通过就绪检查后，打开对应地址创建首个管理员。

公开入口前先创建首个 Owner。使用外部负载均衡器时，配置它按 `/readyz` 摘流，并在 `.env` 中用 `FASTLLM_SHUTDOWN_DEREGISTER_SECS` 设置摘流所需秒数。网关收到 SIGTERM 后立即让 `/readyz` 返回 503，等待该时长后停止接收新连接并排空在途请求。默认的 `FASTLLM_STOP_GRACE_PERIOD=10m` 包含摘流、流式请求和数据库收尾时间。单机没有按就绪状态摘流的代理时，先在入口切走流量。

自动化部署可以在迁移完成后、开启公开入口前，使用网关的数据库配置预建首个 Owner：

```sh
docker compose run --rm -T gateway init-admin site-owner < /path/to/admin-password
```

命令从标准输入读取密码，也支持 `--password-env` 指定环境变量名。已有平台成员时，命令直接成功退出，无需读取密码。通过同一个数据库运行的多个初始化命令只会创建一个首位 Owner。该命令也支持 MySQL 和 SQLite。

## SQLite 单机

```sh
docker compose -f deploy/compose/compose.sqlite.yaml up -d
```

SQLite 版可以直接启动。首次启动会在 `sqlite-data` 卷内创建数据库和主密钥。该配置用于单个网关实例。

## MySQL 业务库

沿用默认部署的环境变量，用 `openssl rand -hex 24` 另外生成 `FASTLLM_MYSQL_ROOT_PASSWORD`。迁移任务通过本地 Unix socket 使用 MySQL 管理账号创建触发器，网关使用仅有业务库权限的账号。 [MySQL 二进制日志与触发器](https://dev.mysql.com/doc/refman/8.0/en/stored-programs-logging.html)

```sh
docker compose -f deploy/compose/compose.mysql.yaml up -d
```

## 独立日志库

选用一个日志库配置，并用 `openssl rand -hex 24` 单独生成 `FASTLLM_LOG_DB_PASSWORD`。已有部署需先停止网关副本和独立投递进程，并排空计费预留、发件箱及待对账的恢复记录。新部署从 `run --rm gateway cutover-request-logs` 那行开始。

PostgreSQL 日志库：

```sh
docker compose stop gateway
docker compose -f compose.yaml -f deploy/compose/compose.logs-postgres.yaml run --rm gateway cutover-request-logs
docker compose -f compose.yaml -f deploy/compose/compose.logs-postgres.yaml up -d
```

ClickHouse 日志库：

```sh
docker compose stop gateway
docker compose -f compose.yaml -f deploy/compose/compose.logs-clickhouse.yaml run --rm gateway cutover-request-logs
docker compose -f compose.yaml -f deploy/compose/compose.logs-clickhouse.yaml up -d
```

MySQL 业务库使用相同流程，把这些命令中的 `compose.yaml` 换成 `deploy/compose/compose.mysql.yaml`，停止网关时也指定该文件。切换成功后，后续启停均沿用相同的文件组合。Compose 会启动切换所需的数据库，并在执行切换前完成 SQL 数据库迁移。

切换前记录各账户的请求数和账单金额，并抽样保存可回查的日志 ID。切换命令中断时保持停写，用同一对业务库和日志库重跑。恢复流量后核对账单、历史日志和投递积压。如需清理业务库中的历史日志副本，在验收后单独执行。

日常停机用对应文件组合执行 `docker compose down`，命名数据卷会保留。`down -v` 会同时删除该部署的数据卷。

## Nginx 反向代理

```sh
docker compose -f compose.yaml -f deploy/compose/compose.nginx.yaml up -d
curl -fsS --retry 15 --retry-all-errors --retry-delay 1 http://127.0.0.1:8080/readyz
```

Nginx 使用原有的 `FASTLLM_BIND_ADDRESS` 和 `FASTLLM_PORT` 发布端口，网关通过 Compose 网络接收请求。配置关闭响应缓冲，SSE 数据随上游输出转发。此叠加文件需要支持 `!reset` 和 `configs.content` 的 Docker Compose。示例提供 HTTP 入口，默认监听宿主机回环地址。公开部署时，配置可信的 HTTPS 入口，由代理覆盖 `X-Forwarded-*`，并验证控制台 Cookie 带 `Secure` 属性。如果 TLS 在另一层代理终止，需调整代理配置以保留可信的原始协议。

PostgreSQL 或 MySQL 部署可以在 `up -d` 后加 `--scale gateway=2`。Nginx 通过 Docker DNS 更新网关副本地址。SQLite 版保持一个网关副本。如已配置独立日志库，完成切换后把 Nginx 文件追加到同一个 Compose 命令。
