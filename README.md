# FastLLM

FastLLM is a self-hosted LLM API gateway compatible with the OpenAI, Anthropic, and Gemini APIs. It provides unified routing, usage management, and billing.

## Quick start

### Start FastLLM with SQLite

You'll need Docker with the Compose plugin, curl, and an OpenAI API key with access to [`gpt-5.4-mini`](https://developers.openai.com/api/docs/models/gpt-5.4-mini).
From the repository root, build the image and start a single gateway:

```sh
docker build -t fastllm:latest .
docker compose -f deploy/compose/compose.sqlite.yaml up -d
curl -fsS --retry 15 --retry-all-errors --retry-delay 1 http://127.0.0.1:8080/readyz
```

Open <http://127.0.0.1:8080> and create the first administrator with **Create and sign in**. The SQLite database and its encryption key are stored in a Docker volume.

### Connect OpenAI and create a FastLLM key

1. In **Groups**, select **New group** and name it `quickstart`.
2. In **Upstreams**, select **New upstream** and name it `openai`. Choose the **OpenAI** provider and **OpenAI Chat** protocol. Set **Base URL** to `https://api.openai.com`, paste your OpenAI API key in **Key**, and add `gpt-5.4-mini` in **Models** by pressing Enter. Under **Routing**, select `quickstart` and save the upstream.
3. In **API keys**, select **New API key**, name it `quickstart`, and select the `quickstart` group. Create the key and copy the generated FastLLM secret. FastLLM bills requests to your administrator account and uses the built-in price for `gpt-5.4-mini`.

### Send a chat request

Paste the FastLLM secret when prompted:

```bash
printf 'FastLLM API key: '
read -r -s FASTLLM_API_KEY
printf '\n'

curl --fail-with-body -sS http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer ${FASTLLM_API_KEY}" \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-5.4-mini","messages":[{"role":"user","content":"Say hello in one sentence."}],"max_completion_tokens":64}'

unset FASTLLM_API_KEY
```

The response contains the reply in `choices[0].message.content`. You can check the request in **Request logs** in the console.

Run `docker compose -f deploy/compose/compose.sqlite.yaml down` to stop the gateway and keep its data. See the [Compose deployment guide](deploy/compose/README.md) for PostgreSQL, MySQL, and reverse-proxy setups.

## Contributing

See the [contribution guide](CONTRIBUTING.md) for pull request and commit formatting.

## Enterprise Adoption and Collaboration

If your team is evaluating FastLLM or running it in production, share your use case in [GitHub Issues](https://github.com/stonepair/FastLLM/issues). We welcome discussions about product integrations, production support, and joint development.

FastLLM is licensed under [AGPL-3.0-only](LICENSE).
