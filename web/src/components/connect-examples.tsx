/**
 * How a client calls the gateway, for each protocol it speaks: a tab per
 * API (OpenAI Chat, Responses, Anthropic, Gemini), and in each the same
 * request as cURL, Python and Node, highlighted and copyable. Shown on
 * the overview while the gateway is set up, in its "Connect" sheet
 * after, and on an API key's page with that key filled in.
 */

import { useState } from "react"
import { FileCode2, type LucideIcon, SquareTerminal } from "lucide-react"
import { useTranslation } from "react-i18next"

import { useHighlightedCode } from "@/hooks/use-highlighted-code"
import {
  CodeBlock,
  CodeBlockActions,
  CodeBlockContent,
  CodeBlockCopyButton,
  CodeBlockHeader,
  CodeBlockLine,
  CodeBlockTitle,
} from "@/components/ui/code-block"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"

/** The client APIs the gateway serves (`crates/server/src/routes`). */
const APIS = ["chat", "responses", "anthropic", "gemini"] as const
type Api = (typeof APIS)[number]
const LANGS = ["curl", "python", "node"] as const
type Lang = (typeof LANGS)[number]

/** Shell variable the examples read the key from. */
const ENV = "FASTLLM_API_KEY"

type Ctx = { base: string; model: string }

/** The request for `api` in `lang`. The key is never inlined: it comes
 * from `FASTLLM_API_KEY`, so a copied snippet holds no secret. */
function snippet(api: Api, lang: Lang, { base, model }: Ctx): string {
  const m = JSON.stringify(model)
  switch (api) {
    case "chat":
      return {
        curl: `curl ${base}/v1/chat/completions \\
  -H "Authorization: Bearer $${ENV}" \\
  -H "Content-Type: application/json" \\
  -d '{"model": ${m}, "messages": [{"role": "user", "content": "Hello"}]}'`,
        python: `import os
from openai import OpenAI

client = OpenAI(base_url="${base}/v1", api_key=os.environ["${ENV}"])
reply = client.chat.completions.create(
    model=${m},
    messages=[{"role": "user", "content": "Hello"}],
)
print(reply.choices[0].message.content)`,
        node: `import OpenAI from "openai"

const client = new OpenAI({
  baseURL: "${base}/v1",
  apiKey: process.env.${ENV},
})
const reply = await client.chat.completions.create({
  model: ${m},
  messages: [{ role: "user", content: "Hello" }],
})
console.log(reply.choices[0].message.content)`,
      }[lang]
    case "responses":
      return {
        curl: `curl ${base}/v1/responses \\
  -H "Authorization: Bearer $${ENV}" \\
  -H "Content-Type: application/json" \\
  -d '{"model": ${m}, "input": "Hello"}'`,
        python: `import os
from openai import OpenAI

client = OpenAI(base_url="${base}/v1", api_key=os.environ["${ENV}"])
reply = client.responses.create(model=${m}, input="Hello")
print(reply.output_text)`,
        node: `import OpenAI from "openai"

const client = new OpenAI({
  baseURL: "${base}/v1",
  apiKey: process.env.${ENV},
})
const reply = await client.responses.create({ model: ${m}, input: "Hello" })
console.log(reply.output_text)`,
      }[lang]
    case "anthropic":
      return {
        curl: `curl ${base}/v1/messages \\
  -H "x-api-key: $${ENV}" \\
  -H "anthropic-version: 2023-06-01" \\
  -H "Content-Type: application/json" \\
  -d '{"model": ${m}, "max_tokens": 1024, "messages": [{"role": "user", "content": "Hello"}]}'`,
        python: `import os
import anthropic

client = anthropic.Anthropic(base_url="${base}", api_key=os.environ["${ENV}"])
reply = client.messages.create(
    model=${m},
    max_tokens=1024,
    messages=[{"role": "user", "content": "Hello"}],
)
print(reply.content[0].text)`,
        node: `import Anthropic from "@anthropic-ai/sdk"

const client = new Anthropic({
  baseURL: "${base}",
  apiKey: process.env.${ENV},
})
const reply = await client.messages.create({
  model: ${m},
  max_tokens: 1024,
  messages: [{ role: "user", content: "Hello" }],
})
console.log(reply.content[0].text)`,
      }[lang]
    case "gemini":
      return {
        curl: `curl ${base}/v1beta/models/${model}:generateContent \\
  -H "x-goog-api-key: $${ENV}" \\
  -H "Content-Type: application/json" \\
  -d '{"contents": [{"parts": [{"text": "Hello"}]}]}'`,
        python: `import os
from google import genai

client = genai.Client(
    api_key=os.environ["${ENV}"],
    http_options={"base_url": "${base}"},
)
reply = client.models.generate_content(model=${m}, contents="Hello")
print(reply.text)`,
        node: `import { GoogleGenAI } from "@google/genai"

const client = new GoogleGenAI({
  apiKey: process.env.${ENV},
  httpOptions: { baseUrl: "${base}" },
})
const reply = await client.models.generateContent({
  model: ${m},
  contents: "Hello",
})
console.log(reply.text)`,
      }[lang]
  }
}

/** Highlighting grammar per language. */
const GRAMMAR: Record<Lang, string> = {
  curl: "bash",
  python: "python",
  node: "javascript",
}

function Code({
  title,
  icon: Icon,
  value,
  lang,
}: {
  title: string
  icon: LucideIcon
  value: string
  lang: string
}) {
  const lines = useHighlightedCode(value, lang)
  return (
    <CodeBlock size="sm">
      <CodeBlockHeader>
        <CodeBlockTitle>
          <Icon />
          {title}
        </CodeBlockTitle>
        <CodeBlockActions>
          <CodeBlockCopyButton value={value} />
        </CodeBlockActions>
      </CodeBlockHeader>
      <CodeBlockContent>
        {lines.map((line, i) => (
          <CodeBlockLine key={i}>{line}</CodeBlockLine>
        ))}
      </CodeBlockContent>
    </CodeBlock>
  )
}

// Default export: loaded lazily (see connect.tsx), with Shiki.
export default function ConnectExamples({
  model,
  secret,
}: {
  /** A model the gateway serves, for the examples. */
  model?: string
  /** An API key: shown in the `export` line so it can be copied
   * ready to run. Without one, the line says where to get one. */
  secret?: string
}) {
  const { t } = useTranslation()
  const [lang, setLang] = useState<Lang>("curl")
  const ctx: Ctx = {
    base: window.location.origin,
    model: model ?? "gpt-4o-mini",
  }
  const exportLine = `export ${ENV}="${secret ?? t("connect.yourKey")}"`
  return (
    <div className="flex flex-col gap-4">
      <Code
        title={t("connect.step1")}
        icon={SquareTerminal}
        value={exportLine}
        lang="bash"
      />
      <Tabs defaultValue="chat" className="gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <TabsList>
            {APIS.map((a) => (
              <TabsTrigger key={a} value={a}>
                {t(`connect.api.${a}`)}
              </TabsTrigger>
            ))}
          </TabsList>
          <ToggleGroup
            type="single"
            variant="outline"
            size="sm"
            value={lang}
            onValueChange={(v) => v && setLang(v as Lang)}
            aria-label={t("connect.language")}
          >
            {LANGS.map((l) => (
              <ToggleGroupItem key={l} value={l}>
                {t(`connect.lang.${l}`)}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        </div>
        {APIS.map((a) => (
          <TabsContent key={a} value={a} className="flex flex-col gap-2">
            <p className="text-sm text-muted-foreground">
              {t(`connect.hint.${a}`)}
            </p>
            <Code
              title={t("connect.step2")}
              icon={lang === "curl" ? SquareTerminal : FileCode2}
              value={snippet(a, lang, ctx)}
              lang={GRAMMAR[lang]}
            />
          </TabsContent>
        ))}
      </Tabs>
    </div>
  )
}
