/**
 * Upstream vendors the console recognises, with their logos.
 *
 * An upstream names its vendor only when the gateway treats it specially
 * (for example DeepSeek or TokenSpeed); most are
 * `generic`. So the vendor is
 * found from the upstream's base URL. DashScope upstreams use Qwen's
 * branding. An upstream at an unknown host has no vendor and
 * shows its initial instead.
 *
 * Logos are LobeHub's icons (`@lobehub/icons-static-svg`, MIT), bundled
 * with the console: no request leaves the page to draw one. A few vendors
 * LobeHub lacks are in `src/assets/vendors`, each under its own licence
 * (see the NOTICE there); they are used as published, unmodified. `mono` logos
 * are a single shape drawn in the text colour, so they follow the light
 * and dark themes; the others keep their brand colours.
 *
 * To add a vendor: pick its icon at https://icons.lobehub.com, import it
 * below (`-color` when it has one), and add an entry to `VENDORS`.
 */

import ai21 from "@lobehub/icons-static-svg/icons/ai21-brand-color.svg?url"
import alibaba from "@lobehub/icons-static-svg/icons/alibaba-color.svg?url"
import alibabacloud from "@lobehub/icons-static-svg/icons/alibabacloud-color.svg?url"
import antgroup from "@lobehub/icons-static-svg/icons/antgroup-color.svg?url"
import anthropic from "@lobehub/icons-static-svg/icons/anthropic.svg?url"
import azure from "@lobehub/icons-static-svg/icons/azure-color.svg?url"
import baichuan from "@lobehub/icons-static-svg/icons/baichuan-color.svg?url"
import aws from "@lobehub/icons-static-svg/icons/aws-color.svg?raw"
import cohere from "@lobehub/icons-static-svg/icons/cohere-color.svg?url"
import deepseek from "@lobehub/icons-static-svg/icons/deepseek-color.svg?url"
import doubao from "@lobehub/icons-static-svg/icons/doubao-color.svg?url"
import fireworks from "@lobehub/icons-static-svg/icons/fireworks-color.svg?url"
import gemini from "@lobehub/icons-static-svg/icons/gemini-color.svg?url"
import groq from "@lobehub/icons-static-svg/icons/groq.svg?url"
import hunyuan from "@lobehub/icons-static-svg/icons/hunyuan-color.svg?url"
import meta from "@lobehub/icons-static-svg/icons/meta-color.svg?url"
import minimax from "@lobehub/icons-static-svg/icons/minimax-color.svg?url"
import mistral from "@lobehub/icons-static-svg/icons/mistral-color.svg?url"
import moonshot from "@lobehub/icons-static-svg/icons/moonshot.svg?url"
import nvidia from "@lobehub/icons-static-svg/icons/nvidia-color.svg?url"
import ollama from "@lobehub/icons-static-svg/icons/ollama.svg?url"
import nova from "@lobehub/icons-static-svg/icons/nova-color.svg?url"
import openai from "@lobehub/icons-static-svg/icons/openai.svg?url"
import openrouter from "@lobehub/icons-static-svg/icons/openrouter.svg?url"
import perplexity from "@lobehub/icons-static-svg/icons/perplexity-color.svg?url"
import qwen from "@lobehub/icons-static-svg/icons/qwen-color.svg?url"
import siliconcloud from "@lobehub/icons-static-svg/icons/siliconcloud-color.svg?url"
import spark from "@lobehub/icons-static-svg/icons/spark-color.svg?url"
import stepfun from "@lobehub/icons-static-svg/icons/stepfun-color.svg?url"
import streamlake from "@lobehub/icons-static-svg/icons/streamlake-color.svg?url"
import together from "@lobehub/icons-static-svg/icons/together-color.svg?url"
import vercel from "@lobehub/icons-static-svg/icons/vercel.svg?url"
import vertex from "@lobehub/icons-static-svg/icons/vertexai-color.svg?url"
import llamaCpp from "@/assets/vendors/llama-cpp.svg?url"
import mlx from "@/assets/vendors/mlx.svg?url"
import mlxDark from "@/assets/vendors/mlx-dark.svg?url"
import teleai from "@/assets/vendors/teleai.png?url"
import tokenspeed from "@/assets/vendors/tokenspeed.svg?url"
// By the SGLang Team, CC BY-NC-ND 4.0, unmodified: src/assets/vendors/NOTICE.md
import sglang from "@/assets/vendors/sglang.svg?url"
import vllm from "@lobehub/icons-static-svg/icons/vllm-color.svg?url"
import wenxin from "@lobehub/icons-static-svg/icons/wenxin-color.svg?url"
import unisound from "@/assets/vendors/unisound.svg?url"
import wan from "@/assets/vendors/wan.png?url"
import xiaomi from "@lobehub/icons-static-svg/icons/xiaomimimo.svg?url"
import xai from "@lobehub/icons-static-svg/icons/xai.svg?url"
import yi from "@lobehub/icons-static-svg/icons/yi-color.svg?url"
import zhipu from "@lobehub/icons-static-svg/icons/zhipu-color.svg?url"

export type Vendor = {
  /** Stable id, as an upstream's `provider` names it when it does. */
  id: string
  /** Brand name; not translated. */
  name: string
  /** Bundled SVG URL. */
  logo: string
  /** Drawn in the text colour (one shape), else in its own colours. */
  mono: boolean
  /** Keep dark brand artwork legible with a light tile in dark mode. */
  logoOnLightBackground?: boolean
  /**
   * The SVG's markup, for a logo that mixes the text colour with brand
   * colours (AWS: the word follows the theme, the arrow stays orange).
   * Drawn inline, since an `<img>` would draw `currentColor` black.
   */
  svg?: string
  /** Wordmark used as the preset button label, with a theme-specific variant. */
  wordmark?: { light: string; dark: string }
  /** API hosts, matched as the host or a subdomain of it. */
  domains: string[]
}

export const VENDORS: Vendor[] = [
  // Self-hosted inference servers have no identifying API domain.
  { id: "vllm", name: "vLLM", logo: vllm, mono: false, domains: [] },
  { id: "sglang", name: "SGLang", logo: sglang, mono: false, domains: [] },
  {
    id: "tensorrt-llm",
    name: "TensorRT-LLM",
    logo: nvidia,
    mono: false,
    domains: [],
  },
  {
    id: "mlx",
    name: "MLX",
    logo: mlx,
    mono: true,
    wordmark: { light: mlx, dark: mlxDark },
    domains: [],
  },
  {
    id: "llama-cpp",
    name: "llama.cpp",
    logo: llamaCpp,
    mono: true,
    domains: [],
  },
  {
    id: "tokenspeed",
    name: "TokenSpeed",
    logo: tokenspeed,
    mono: false,
    logoOnLightBackground: true,
    domains: [],
  },
  // International
  {
    id: "openai",
    name: "OpenAI",
    logo: openai,
    mono: true,
    domains: ["openai.com"],
  },
  {
    id: "anthropic",
    name: "Anthropic",
    logo: anthropic,
    mono: true,
    domains: ["anthropic.com"],
  },
  {
    id: "gemini",
    name: "Gemini",
    logo: gemini,
    mono: false,
    domains: ["generativelanguage.googleapis.com"],
  },
  {
    id: "azure",
    name: "Azure",
    logo: azure,
    mono: false,
    domains: ["openai.azure.com", "azure.com"],
  },
  {
    id: "bedrock",
    name: "Amazon Bedrock",
    logo: "",
    svg: aws,
    mono: false,
    domains: ["amazonaws.com", "api.aws"],
  },
  {
    id: "vertex",
    name: "Vertex AI",
    logo: vertex,
    mono: false,
    domains: ["aiplatform.googleapis.com"],
  },
  { id: "xai", name: "xAI", logo: xai, mono: true, domains: ["x.ai"] },
  // Model makers without an API of their own here: for naming whose
  // model a price is (Llama on Bedrock is Meta's).
  { id: "meta", name: "Meta", logo: meta, mono: false, domains: [] },
  { id: "amazon", name: "Amazon", logo: nova, mono: false, domains: [] },
  {
    id: "nvidia",
    name: "NVIDIA",
    logo: nvidia,
    mono: false,
    domains: ["nvidia.com"],
  },
  { id: "ai21", name: "AI21", logo: ai21, mono: false, domains: ["ai21.com"] },
  {
    id: "mistral",
    name: "Mistral",
    logo: mistral,
    mono: false,
    domains: ["mistral.ai"],
  },
  {
    id: "cohere",
    name: "Cohere",
    logo: cohere,
    mono: false,
    domains: ["cohere.com", "cohere.ai"],
  },
  { id: "groq", name: "Groq", logo: groq, mono: true, domains: ["groq.com"] },
  {
    id: "perplexity",
    name: "Perplexity",
    logo: perplexity,
    mono: false,
    domains: ["perplexity.ai"],
  },
  {
    id: "together",
    name: "Together",
    logo: together,
    mono: false,
    domains: ["together.xyz", "together.ai"],
  },
  {
    id: "fireworks",
    name: "Fireworks",
    logo: fireworks,
    mono: false,
    domains: ["fireworks.ai"],
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    logo: openrouter,
    mono: true,
    domains: ["openrouter.ai"],
  },
  {
    id: "vercel",
    name: "Vercel AI Gateway",
    logo: vercel,
    mono: true,
    domains: ["ai-gateway.vercel.sh"],
  },
  {
    id: "ollama",
    name: "Ollama",
    logo: ollama,
    mono: true,
    domains: ["ollama.com"],
  },
  // China
  {
    id: "deepseek",
    name: "DeepSeek",
    logo: deepseek,
    mono: false,
    domains: ["deepseek.com"],
  },
  {
    id: "qwen",
    name: "通义千问",
    logo: qwen,
    mono: false,
    domains: [],
  },
  {
    id: "dashscope",
    name: "阿里云百炼",
    logo: alibabacloud,
    mono: false,
    domains: ["dashscope-intl.aliyuncs.com", "maas.aliyuncs.com"],
  },
  {
    id: "dashscope_cn",
    name: "阿里云百炼（北京）",
    logo: alibabacloud,
    mono: false,
    domains: ["dashscope.aliyuncs.com", "cn-beijing.maas.aliyuncs.com"],
  },
  {
    id: "moonshot",
    name: "Moonshot",
    logo: moonshot,
    mono: true,
    domains: ["moonshot.cn", "moonshot.ai"],
  },
  {
    id: "zhipu",
    name: "智谱",
    logo: zhipu,
    mono: false,
    domains: ["bigmodel.cn", "z.ai"],
  },
  {
    id: "doubao",
    name: "豆包",
    logo: doubao,
    mono: false,
    domains: ["volces.com", "volcengine.com"],
  },
  {
    id: "minimax",
    name: "MiniMax",
    logo: minimax,
    mono: false,
    domains: ["minimax.cn", "minimax.chat", "minimaxi.com", "minimax.io"],
  },
  {
    id: "antgroup",
    name: "蚂蚁数科",
    logo: antgroup,
    mono: false,
    domains: [],
  },
  { id: "xiaomi", name: "小米", logo: xiaomi, mono: true, domains: [] },
  { id: "alibaba", name: "阿里巴巴", logo: alibaba, mono: false, domains: [] },
  { id: "wan", name: "通义万相", logo: wan, mono: false, domains: [] },
  { id: "unisound", name: "云知声", logo: unisound, mono: false, domains: [] },
  { id: "xing", name: "星辰大模型", logo: teleai, mono: false, domains: [] },
  {
    id: "vanchin",
    name: "快手万擎",
    logo: streamlake,
    mono: false,
    domains: ["wanqing.streamlakeapi.com"],
  },
  {
    id: "siliconcloud",
    name: "硅基流动",
    logo: siliconcloud,
    mono: false,
    domains: ["siliconflow.cn", "siliconflow.com"],
  },
  {
    id: "baichuan",
    name: "百川",
    logo: baichuan,
    mono: false,
    domains: ["baichuan-ai.com"],
  },
  {
    id: "hunyuan",
    name: "腾讯混元",
    logo: hunyuan,
    mono: false,
    domains: ["hunyuan.cloud.tencent.com", "hunyuan.tencentcloudapi.com"],
  },
  {
    id: "wenxin",
    name: "文心一言",
    logo: wenxin,
    mono: false,
    domains: ["qianfan.baidubce.com", "aip.baidubce.com"],
  },
  {
    id: "spark",
    name: "讯飞星火",
    logo: spark,
    mono: false,
    domains: ["xf-yun.com"],
  },
  {
    id: "stepfun",
    name: "阶跃星辰",
    logo: stepfun,
    mono: false,
    domains: ["stepfun.com"],
  },
  {
    id: "yi",
    name: "零一万物",
    logo: yi,
    mono: false,
    domains: ["lingyiwanwu.com", "01.ai"],
  },
]

/** Vendors by id. */
export const vendorById = new Map(VENDORS.map((v) => [v.id, v]))
const byId = vendorById

/** The host of `baseUrl`, lower-cased; none when it is not an http(s) URL. */
export function hostOf(baseUrl: string | undefined): string | undefined {
  if (!baseUrl) return undefined
  try {
    const url = new URL(baseUrl)
    if (url.protocol !== "https:" && url.protocol !== "http:") return undefined
    return url.hostname.toLowerCase()
  } catch {
    return undefined
  }
}

/** DashScope can be the supplier for a Qwen or a third-party model. */
export function isDashscopeVendor(id: string | undefined): boolean {
  return id === "dashscope" || id === "dashscope_cn"
}

/** The upstream's display brand, using the named adapter or its API domain. */
export function vendorOf(
  provider: string | null | undefined,
  baseUrl: string | undefined
): Vendor | undefined {
  const named = provider ? byId.get(provider) : undefined
  if (named) return named
  const endpoint = vendorOfEndpoint(baseUrl)
  return isDashscopeVendor(endpoint?.id) ? byId.get("qwen") : endpoint
}

/** The supplier operating the API domain, preferring the most specific match. */
export function vendorOfEndpoint(
  baseUrl: string | undefined
): Vendor | undefined {
  const host = hostOf(baseUrl)
  if (!host) return undefined
  let best: { vendor: Vendor; length: number } | undefined
  for (const vendor of VENDORS) {
    for (const d of vendor.domains) {
      if (
        (host === d || host.endsWith(`.${d}`)) &&
        d.length > (best?.length ?? 0)
      ) {
        best = { vendor, length: d.length }
      }
    }
  }
  return best?.vendor
}

/** Model name prefixes of each vendor's own models, most specific first. */
const MODEL_PREFIXES: [RegExp, string][] = [
  [
    /^(ft:)?(gpt-|o\d|chatgpt|chat-latest|dall-e|whisper|tts-|text-embedding|davinci|babbage)/,
    "openai",
  ],
  [/^(claude|computer-use)/, "anthropic"],
  [/^(gemini|gemma|imagen|veo|lyria|learnlm|deep-research)/, "gemini"],
  [/^grok/, "xai"],
  [
    /^(mistral|mixtral|codestral|ministral|pixtral|magistral|devstral|voxtral|open-mistral|labs-leanstral)/,
    "mistral",
  ],
  [/^(command|embed-|rerank-)/, "cohere"],
  [/^(deepseek|v3|r1)/, "deepseek"],
  [/^(llama|codellama)/, "meta"],
  [/^(nova|titan)/, "amazon"],
  [/^(jamba|j2)/, "ai21"],
  [/^(sonar|pplx)/, "perplexity"],
  [/^nemotron/, "nvidia"],
  [/^(qwen|qwq|qvq|tongyi-intent-detect-)/, "qwen"],
  [/^wan(?:x-|[\d.]+-)/, "wan"],
  [/^(fun-asr-|gui-plus(?:$|-)|tongyi-xiaomi-analysis-|z-image-)/, "alibaba"],
  [/^(moonshot|kimi)/, "moonshot"],
  [/^(zai-)?(glm|chatglm|cogview)/, "zhipu"],
  [/^doubao/, "doubao"],
  [/^(abab|minimax|speech-\d)/, "minimax"],
  [/^baichuan/, "baichuan"],
  [/^hunyuan/, "hunyuan"],
  [/^ernie/, "wenxin"],
  [/^(spark|generalv)/, "spark"],
  [/^step-/, "stepfun"],
  [/^ling-/, "antgroup"],
  [/^mimo-/, "xiaomi"],
  [/^unisound-/, "unisound"],
  [/^xing\d/, "xing"],
  [/^yi-/, "yi"],
]

/** Bedrock's maker prefixes that are not vendor ids here. */
const BEDROCK_PREFIXES = new Set([
  "moonshotai",
  "zai",
  "writer",
  "google",
  "twelvelabs",
])

/**
 * The vendor whose model `model` is, from its name (`gpt-4o` is
 * OpenAI's, `claude-sonnet-4` Anthropic's). A routing prefix such as
 * `openai/` or `anthropic.` is skipped. None for unknown names.
 */
export function vendorOfModel(model: string): Vendor | undefined {
  let name = model.toLowerCase().replace(/^cmaas-/, "")
  // `openrouter/anthropic/claude-…`: the last path segment is the model.
  name = name.slice(name.lastIndexOf("/") + 1)
  // `us.anthropic.claude-…` (Bedrock's cross-region profiles): a region
  // before the vendor.
  name = name.replace(/^(us|us-gov|eu|apac|au|jp|ca|in|global)\./, "")
  // `anthropic.claude-…` (Bedrock): a vendor id before a dot.
  const dot = name.indexOf(".")
  if (
    dot > 0 &&
    (byId.has(name.slice(0, dot)) || BEDROCK_PREFIXES.has(name.slice(0, dot)))
  )
    name = name.slice(dot + 1)
  const hit = MODEL_PREFIXES.find(([re]) => re.test(name))
  return hit ? byId.get(hit[1]) : undefined
}
