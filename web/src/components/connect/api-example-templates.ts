import type { ConversationProtocol } from "@/api/api-key-models"
import { quotePosixShell } from "./shell"

/** The client APIs the gateway serves (`crates/server/src/routes`). */
export const APIS = ["chat", "responses", "anthropic", "gemini"] as const
export type Api = (typeof APIS)[number]
export const EXAMPLE_FORMATS = ["curl", "python", "node"] as const
export type ExampleFormat = (typeof EXAMPLE_FORMATS)[number]

export const API_PROTOCOLS = {
  chat: "openai_chat",
  responses: "openai_responses",
  anthropic: "anthropic",
  gemini: "gemini",
} as const satisfies Record<Api, ConversationProtocol>

const OPENAI_ENV = { base: "OPENAI_BASE_URL", key: "OPENAI_API_KEY" }
const GEMINI_ENV = { base: "GOOGLE_GEMINI_BASE_URL", key: "GEMINI_API_KEY" }

function environment(api: Api, lang: ExampleFormat) {
  switch (api) {
    case "chat":
    case "responses":
      return OPENAI_ENV
    case "anthropic":
      return {
        base: "ANTHROPIC_BASE_URL",
        key: lang === "curl" ? "ANTHROPIC_AUTH_TOKEN" : "ANTHROPIC_API_KEY",
      }
    case "gemini":
      return GEMINI_ENV
  }
}

/** Request code uses the variables from the terminal setup block. */
export function buildApiRequestExample(
  api: Api,
  lang: ExampleFormat,
  model: string
): string {
  const { base, key } = environment(api, lang)
  const m = JSON.stringify(model)
  switch (api) {
    case "chat":
      return {
        curl: `curl "$${base}/chat/completions" \\
  -H "Authorization: Bearer $${key}" \\
  -H "Content-Type: application/json" \\
  -d ${quotePosixShell(`{"model": ${m}, "messages": [{"role": "user", "content": "Hello"}]}`)}`,
        python: `import os
from openai import OpenAI

client = OpenAI(base_url=os.environ["${base}"], api_key=os.environ["${key}"])
reply = client.chat.completions.create(
    model=${m},
    messages=[{"role": "user", "content": "Hello"}],
)
print(reply.choices[0].message.content)`,
        node: `import OpenAI from "openai"

const client = new OpenAI({
  baseURL: process.env.${base},
  apiKey: process.env.${key},
})
const reply = await client.chat.completions.create({
  model: ${m},
  messages: [{ role: "user", content: "Hello" }],
})
console.log(reply.choices[0].message.content)`,
      }[lang]
    case "responses":
      return {
        curl: `curl "$${base}/responses" \\
  -H "Authorization: Bearer $${key}" \\
  -H "Content-Type: application/json" \\
  -d ${quotePosixShell(`{"model": ${m}, "input": "Hello"}`)}`,
        python: `import os
from openai import OpenAI

client = OpenAI(base_url=os.environ["${base}"], api_key=os.environ["${key}"])
reply = client.responses.create(model=${m}, input="Hello")
print(reply.output_text)`,
        node: `import OpenAI from "openai"

const client = new OpenAI({
  baseURL: process.env.${base},
  apiKey: process.env.${key},
})
const reply = await client.responses.create({ model: ${m}, input: "Hello" })
console.log(reply.output_text)`,
      }[lang]
    case "anthropic":
      return {
        curl: `curl "$${base}/v1/messages" \\
  -H "x-api-key: $${key}" \\
  -H "anthropic-version: 2023-06-01" \\
  -H "Content-Type: application/json" \\
  -d ${quotePosixShell(`{"model": ${m}, "max_tokens": 1024, "messages": [{"role": "user", "content": "Hello"}]}`)}`,
        python: `import os
import anthropic

client = anthropic.Anthropic(base_url=os.environ["${base}"], api_key=os.environ["${key}"])
reply = client.messages.create(
    model=${m},
    max_tokens=1024,
    messages=[{"role": "user", "content": "Hello"}],
)
for block in reply.content:
    if block.type == "text":
        print(block.text)`,
        node: `import Anthropic from "@anthropic-ai/sdk"

const client = new Anthropic({
  baseURL: process.env.${base},
  apiKey: process.env.${key},
})
const reply = await client.messages.create({
  model: ${m},
  max_tokens: 1024,
  messages: [{ role: "user", content: "Hello" }],
})
for (const block of reply.content) {
  if (block.type === "text") console.log(block.text)
}`,
      }[lang]
    case "gemini":
      return {
        curl: `curl "$${base}/v1beta/models/${encodeURIComponent(model)}:generateContent" \\
  -H "x-goog-api-key: $${key}" \\
  -H "Content-Type: application/json" \\
  -d '{"contents": [{"parts": [{"text": "Hello"}]}]}'`,
        python: `import os
from google import genai

client = genai.Client(
    api_key=os.environ["${key}"],
    http_options={"base_url": os.environ["${base}"], "api_version": "v1beta"},
)
reply = client.models.generate_content(model=${m}, contents="Hello")
print(reply.text)`,
        node: `import { GoogleGenAI } from "@google/genai"

const client = new GoogleGenAI({
  apiKey: process.env.${key},
  httpOptions: { baseUrl: process.env.${base}, apiVersion: "v1beta" },
})
const reply = await client.models.generateContent({
  model: ${m},
  contents: "Hello",
})
console.log(reply.text)`,
      }[lang]
  }
}

export function buildApiEnvironment(
  api: Api,
  format: ExampleFormat,
  baseUrl: string,
  secret: string
) {
  const { base, key } = environment(api, format)
  const url = api === "chat" || api === "responses" ? `${baseUrl}/v1` : baseUrl
  return `export ${base}=${quotePosixShell(url)}\nexport ${key}=${quotePosixShell(secret)}`
}
