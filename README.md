<p align="center">
  <a href="https://fastllm.vip">
    <img src="https://fastllm.vip/favicon-96.png" alt="FastLLM website" width="64" height="64">
  </a>
</p>

<h1 align="center">FastLLM</h1>

<p align="center">High-performance, self-hosted AI gateway built in Rust for teams and enterprises.</p>

<p align="center">
  <a href="https://fastllm.vip">Website</a> ·
  <a href="https://fastllm.vip/docs/">Documentation</a> ·
  <a href="https://fastllm.vip/zh-cn/docs/">中文文档</a> ·
  <a href="https://github.com/stonepair/FastLLM/issues">Issues</a>
</p>

FastLLM routes requests across model providers and other FastLLM instances. Give each application its own API key, choose which models it can access, and track token usage and costs in the console.

## Quick start

You’ll need Docker with the Compose plugin and `curl`. Start a single gateway with SQLite from a source checkout.

```sh
git clone https://github.com/stonepair/FastLLM.git
cd FastLLM
docker build -t fastllm:latest .
docker compose -f deploy/compose/compose.sqlite.yaml up -d
curl -fsS --retry 15 --retry-all-errors --retry-delay 1 http://127.0.0.1:8080/readyz
```

When `/readyz` returns `{"status":"ready"}`, open <http://127.0.0.1:8080> and select **Create and sign in** to create the first administrator. FastLLM stores the SQLite database and its encryption key in a Docker volume.

### Send your first request

Use an OpenAI API key with access to `gpt-5.4-mini` for this example.

1. In **Groups**, create a group named `quickstart`.
2. In **Upstreams**, add an **OpenAI** upstream using the **OpenAI Chat** protocol. Set the base URL to `https://api.openai.com`, enter your OpenAI key, add `gpt-5.4-mini`, and assign the upstream to `quickstart`.
3. In **API keys**, create a key with access to `quickstart` and copy its FastLLM secret.

```bash
read -r -s -p 'FastLLM API key: ' FASTLLM_API_KEY
printf '\n'

curl --fail-with-body -sS http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer ${FASTLLM_API_KEY}" \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-5.4-mini","messages":[{"role":"user","content":"Say hello."}],"max_completion_tokens":64}'

unset FASTLLM_API_KEY
```

Read the reply in `choices[0].message.content`. In **Request logs**, you can see which upstream handled the call and inspect its usage. See the [full quick start](https://fastllm.vip/docs/quick-start/) for console settings and troubleshooting.

Run `docker compose -f deploy/compose/compose.sqlite.yaml down` to stop the gateway and keep its data.

## Documentation

- [Deploy FastLLM](https://fastllm.vip/docs/deploy/) with SQLite, PostgreSQL, or MySQL, or use the [Kubernetes manifests](deploy/kubernetes/).
- [Connect the OpenAI SDK](https://fastllm.vip/docs/sdks/) or look up [gateway API endpoints](https://fastllm.vip/docs/gateway-api/).
- [Configure model routing](https://fastllm.vip/docs/routing/) or [chain FastLLM gateways](https://fastllm.vip/docs/gateway-chaining/) across teams and shared infrastructure.
- [Inspect requests and usage](https://fastllm.vip/docs/request-logs/) by tracing the upstream, tokens, and cost of a request.

## Contributing

Report bugs, propose integrations, or share how your team uses FastLLM in [GitHub Issues](https://github.com/stonepair/FastLLM/issues). Before opening a pull request, read the [contribution guide](https://github.com/stonepair/FastLLM/blob/main/CONTRIBUTING.md).

## License

FastLLM is licensed under [AGPL-3.0-only](LICENSE).
