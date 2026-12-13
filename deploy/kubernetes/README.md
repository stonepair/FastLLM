# FastLLM Kubernetes 部署

这套配置使用外置 PostgreSQL 和 Redis。网关默认两个副本，通过集群内的 `fastllm:8080` Service 提供服务。网关 Pod 可以更换，业务数据和运行状态由共享后端保存。

## 部署

以下命令在仓库根目录运行。先将 [gateway.yaml](gateway.yaml) 和 [migrate.yaml](migrate.yaml) 里的镜像改成同一个已发布的版本。

复制 `deploy/kubernetes/secrets.env.example` 为 `deploy/kubernetes/.env`，设置权限为 `600`，再填写真实值。用对应版本的镜像运行 `keygen` 生成主密钥，后续升级沿用同一把密钥。迁移 URL 指向数据库直连地址，迁移用户需要创建和升级业务库结构的权限。多个部署共用 Redis 时，为每个部署设置不同的 `FASTLLM_REDIS_PREFIX`。

```sh
kubectl create namespace fastllm
kubectl -n fastllm create secret generic fastllm-env --from-env-file=deploy/kubernetes/.env

kubectl -n fastllm apply -f deploy/kubernetes/migrate.yaml
kubectl -n fastllm wait --for=condition=complete job/fastllm-migrate --timeout=300s

kubectl -n fastllm apply -f deploy/kubernetes/gateway.yaml
kubectl -n fastllm rollout status deployment/fastllm
kubectl -n fastllm port-forward service/fastllm 8080:8080
```

迁移 Job 完成后再部署网关。端口转发后可打开 `http://127.0.0.1:8080`，也可以请求 `/readyz` 检查 PostgreSQL 和 Redis 的连通性。

先通过端口转发创建首个 Owner，再开放入口。对外入口应启用 HTTPS、覆盖客户端传入的 `X-Forwarded-*` 头，并限制客户端直连网关。配置 `/readyz` 摘流和 `/health` 存活探测，流式响应关闭代理缓冲。

升级时，先用新镜像和新的 Job 名称执行迁移，等待完成后再应用新的网关镜像。Job 的名称修改后，`kubectl wait` 也使用同一个名称。

网关收到 SIGTERM 后立即让 `/readyz` 返回 503。模板留出 20 秒让入口停止向该副本分配流量，随后关闭监听并等待在途请求完成。终止窗口默认 600 秒，包含摘流等待、在途请求和数据库收尾。根据入口摘流延迟和实际流式请求时长调整窗口，并给数据库收尾预留 30 秒（默认值）。用长 SSE 验证滚动升级后流能结束且只结算一次。

升级前保存业务库备份和可用的 `FASTLLM_SECRET_KEY`。先在预生产环境验证旧版镜像能否读取迁移后的库，再决定能否直接回滚镜像。若需恢复数据库，先停止写入，在独立实例恢复并核对余额、订单和日志，再决定切回方式。有在途支付时，切回前核对渠道交易，避免覆盖备份之后的到账或退款记录。
