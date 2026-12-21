/**
 * How a client calls the gateway, for each protocol it speaks: a tab per
 * API (OpenAI Chat, Responses, Anthropic, Gemini), and in each the same
 * request as cURL, Python and Node, highlighted and copyable. Shown on
 * the overview while the gateway is set up, in its "Connect" sheet
 * after, and on an API key's page with that key filled in.
 */

import { useState } from "react"
import {
  CodeXml,
  FileCode2,
  type LucideIcon,
  SquareTerminal,
} from "lucide-react"
import { useTranslation } from "react-i18next"

import anthropic from "@lobehub/icons-static-svg/icons/anthropic.svg?url"
import apple from "@lobehub/icons-static-svg/icons/apple.svg?url"
import claudeCode from "@lobehub/icons-static-svg/icons/claudecode-color.svg?url"
import codex from "@lobehub/icons-static-svg/icons/codex-color.svg?url"
import gemini from "@lobehub/icons-static-svg/icons/gemini-color.svg?url"
import openai from "@lobehub/icons-static-svg/icons/openai.svg?url"
import opencode from "@lobehub/icons-static-svg/icons/opencode.svg?url"
import geminiCli from "@/assets/vendors/gemini-cli.svg?url"
import linux from "@/assets/vendors/linux.svg?url"
import nodejs from "@/assets/vendors/nodejs.svg?url"
import powershell from "@/assets/vendors/powershell.svg?url"
import python from "@/assets/vendors/python.svg?url"
import {
  preferredModel,
  type ApiKeyModels,
  type ConversationProtocol,
} from "@/api/api-key-models"
import {
  APIS,
  API_PROTOCOLS,
  EXAMPLE_FORMATS,
  buildApiEnvironment,
  buildApiRequestExample,
  type Api,
  type ExampleFormat,
} from "./api-example-templates"
import {
  CLI_CLIENTS,
  CLI_PROTOCOLS,
  SHELLS,
  buildCliExample,
} from "./cli-config-templates"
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

const CLIENT_LOGOS = { claude: claudeCode, codex, geminiCli, opencode }
const API_LOGOS = { chat: openai, responses: openai, anthropic, gemini }
const SDK_LOGOS = { python, node: nodejs }

/** Highlighting grammar per language. */
const GRAMMAR: Record<ExampleFormat, string> = {
  curl: "bash",
  python: "python",
  node: "javascript",
}

function ExampleCodeBlock({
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
    <CodeBlock variant="terminal">
      <CodeBlockHeader className="min-h-10 justify-between border-b border-border bg-card px-3 py-2">
        <CodeBlockTitle className="flex items-center gap-2 text-xs *:[svg]:me-0">
          <Icon aria-hidden className="shrink-0 text-muted-foreground" />
          <span className="truncate">{title}</span>
        </CodeBlockTitle>
        <CodeBlockActions className="m-0">
          <CodeBlockCopyButton
            value={value}
            showLabel
            size="xs"
            variant="outline"
            className="data-[copied=true]:border-success/40 data-[copied=true]:text-success"
          />
        </CodeBlockActions>
      </CodeBlockHeader>
      <CodeBlockContent
        aria-label={title}
        className="px-4 py-3.5 text-[0.8125rem] leading-6 group-has-data-[slot=code-block-header]/code-block:pt-3.5"
      >
        {lines.map((line, i) => (
          <CodeBlockLine key={i}>{line}</CodeBlockLine>
        ))}
      </CodeBlockContent>
    </CodeBlock>
  )
}

function TabLogo({ src, mono }: { src: string; mono?: boolean }) {
  return (
    <img
      src={src}
      alt=""
      className="size-4 shrink-0 object-contain data-[mono]:dark:invert"
      data-mono={mono || undefined}
    />
  )
}

type ConnectExampleProps = {
  model?: string
  secret?: string
  defaultApi?: Api
  modelsByProtocol?: ApiKeyModels
  onProtocolChange?: (protocol: ConversationProtocol) => void
}

function ApiExamples({
  model,
  secret,
  defaultApi = "chat",
  modelsByProtocol,
  onProtocolChange,
}: ConnectExampleProps) {
  const { t } = useTranslation()
  const [lang, setLang] = useState<ExampleFormat>("curl")
  return (
    <Tabs
      defaultValue={defaultApi}
      className="gap-3"
      onValueChange={(api) => {
        const selected = APIS.find((item) => item === api)
        if (selected) onProtocolChange?.(API_PROTOCOLS[selected])
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <TabsList
          aria-label={t("connect.clients.api")}
          className="max-w-full flex-wrap gap-y-1 group-data-horizontal/tabs:h-auto"
        >
          {APIS.map((a) => (
            <TabsTrigger key={a} value={a}>
              <TabLogo src={API_LOGOS[a]} mono={a !== "gemini"} />
              {t(`connect.api.${a}`)}
            </TabsTrigger>
          ))}
        </TabsList>
        <ToggleGroup
          type="single"
          variant="outline"
          size="sm"
          className="max-w-full flex-wrap"
          value={lang}
          onValueChange={(v) => v && setLang(v as ExampleFormat)}
          aria-label={t("connect.language")}
        >
          {EXAMPLE_FORMATS.map((l) => (
            <ToggleGroupItem key={l} value={l}>
              {l === "curl" ? (
                <SquareTerminal aria-hidden />
              ) : (
                <TabLogo src={SDK_LOGOS[l]} />
              )}
              {t(`connect.lang.${l}`)}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
      </div>
      {APIS.map((a) => {
        const selectedModel = modelsByProtocol
          ? preferredModel(modelsByProtocol[API_PROTOCOLS[a]], model)
          : (model ?? t("connect.yourModel"))
        if (!selectedModel) return <NoProtocolModels key={a} tab={a} />
        const exports = buildApiEnvironment(
          a,
          lang,
          window.location.origin,
          secret ?? t("connect.yourKey")
        )
        return (
          <TabsContent key={a} value={a} className="space-y-2">
            <p className="text-sm text-muted-foreground">
              {t(`connect.hint.${a}`)}
            </p>
            <ExampleCodeBlock
              title={t("connect.step1")}
              icon={SquareTerminal}
              value={exports}
              lang="bash"
            />
            <ExampleCodeBlock
              title={t("connect.step2")}
              icon={lang === "curl" ? SquareTerminal : FileCode2}
              value={buildApiRequestExample(a, lang, selectedModel)}
              lang={GRAMMAR[lang]}
            />
          </TabsContent>
        )
      })}
    </Tabs>
  )
}

function NoProtocolModels({ tab }: { tab: string }) {
  const { t } = useTranslation()
  return (
    <TabsContent value={tab}>
      <p className="text-sm text-muted-foreground">
        {t("connect.noProtocolModels")}
      </p>
    </TabsContent>
  )
}

// Loaded lazily (see index.tsx), with Shiki.
export default function ConnectExamples({
  clientTools,
  ...props
}: ConnectExampleProps & { clientTools?: boolean }) {
  const { t } = useTranslation()
  const [shell, setShell] = useState<(typeof SHELLS)[number]>("bash")
  if (!clientTools) return <ApiExamples {...props} />

  const baseUrl = window.location.origin
  const secret = props.secret ?? t("connect.yourKey")
  return (
    <Tabs
      defaultValue="claude"
      className="gap-4"
      onValueChange={(value) => {
        const client = CLI_CLIENTS.find((item) => item === value)
        props.onProtocolChange?.(
          client
            ? CLI_PROTOCOLS[client]
            : API_PROTOCOLS[props.defaultApi ?? "chat"]
        )
      }}
    >
      <TabsList
        aria-label={t("connect.clientLabel")}
        className="max-w-full flex-wrap gap-y-1 group-data-horizontal/tabs:h-auto"
      >
        {CLI_CLIENTS.map((client) => (
          <TabsTrigger key={client} value={client}>
            <TabLogo src={CLIENT_LOGOS[client]} mono={client === "opencode"} />
            {t(`connect.clients.${client}`)}
          </TabsTrigger>
        ))}
        <TabsTrigger value="api">
          <CodeXml aria-hidden />
          {t("connect.clients.api")}
        </TabsTrigger>
      </TabsList>
      {CLI_CLIENTS.map((client) => {
        const model = props.modelsByProtocol
          ? preferredModel(
              props.modelsByProtocol[CLI_PROTOCOLS[client]],
              props.model
            )
          : (props.model ?? t("connect.yourModel"))
        if (!model) return <NoProtocolModels key={client} tab={client} />
        const { file, terminal } = buildCliExample(
          client,
          shell,
          baseUrl,
          model,
          secret
        )
        return (
          <TabsContent
            key={client}
            value={client}
            className="min-w-0 space-y-3"
          >
            <p className="text-sm text-muted-foreground">
              {t(`connect.clientHint.${client}`)}
            </p>
            {file && (
              <ExampleCodeBlock
                title={file.path}
                icon={FileCode2}
                value={file.content}
                lang={file.lang}
              />
            )}
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              className="max-w-full flex-wrap"
              value={shell}
              onValueChange={(value) => {
                if (value === "bash" || value === "powershell") setShell(value)
              }}
              aria-label={t("connect.shellLabel")}
            >
              <ToggleGroupItem value="bash" className="gap-1.5">
                <span className="flex items-center gap-0.5" aria-hidden>
                  <img src={apple} alt="" className="size-3.5 dark:invert" />
                  <img src={linux} alt="" className="size-3.5 dark:invert" />
                </span>
                macOS / Linux
              </ToggleGroupItem>
              <ToggleGroupItem value="powershell" className="gap-1.5">
                <img src={powershell} alt="" className="size-4 shrink-0" />
                PowerShell
              </ToggleGroupItem>
            </ToggleGroup>
            <ExampleCodeBlock
              title={t("connect.step1")}
              icon={SquareTerminal}
              value={terminal}
              lang={shell}
            />
          </TabsContent>
        )
      })}
      <TabsContent value="api" className="min-w-0">
        <ApiExamples {...props} />
      </TabsContent>
    </Tabs>
  )
}
