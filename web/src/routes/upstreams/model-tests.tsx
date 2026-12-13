/**
 * Testing an upstream's models with real requests: the state of each test
 * and the controls the models dialog (`models-cell.tsx`) puts on its rows.
 */

import { useEffect, useId, useRef, useState } from "react"
import { Link } from "@tanstack/react-router"
import { CircleCheck, CircleX, Play } from "lucide-react"
import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import { testUpstream } from "@/api/upstreams"
import type { Upstream, ModelTest } from "@/api/types"
import { Button } from "@/components/ui/button"
import { Label } from "@/components/ui/label"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { duration } from "@/lib/format"
import { cn } from "@/lib/utils"

/** A model's test in progress or done. */
export type TestRow =
  | { state: "idle" }
  | { state: "running" }
  | { state: "done"; result: ModelTest }
  | { state: "error"; message: string }

export type ModelTestRunner = (
  model: string,
  stream: boolean
) => Promise<ModelTest>

/**
 * Tests of an upstream's models with real requests ("hi", a few tokens
 * out), one at a time. Every test is a request in the request log,
 * marked as a test. Unmounting stops a run from starting further tests.
 */
export function useModelTests(
  upstream: Upstream | ((model: string) => Upstream | undefined)
) {
  const { t } = useTranslation()
  return useModelTestRunner(async (model, stream) => {
    const ch = typeof upstream === "function" ? upstream(model) : upstream
    if (!ch) throw new Error(t("upstreams.testNoUpstream"))
    return testUpstream(ch.id, { model, stream })
  })
}

export function useModelTestRunner(test: ModelTestRunner) {
  const { t } = useTranslation()
  const [stream, setStream] = useState(false)
  const [rows, setRows] = useState<Record<string, TestRow>>({})
  const [busy, setBusy] = useState(false)
  const stopped = useRef(false)
  useEffect(() => {
    stopped.current = false
    return () => {
      stopped.current = true
    }
  }, [])

  const run = async (list: string[]) => {
    setBusy(true)
    for (const model of list) {
      if (stopped.current) break
      setRows((r) => ({ ...r, [model]: { state: "running" } }))
      try {
        const result = await test(model, stream)
        setRows((r) => ({ ...r, [model]: { state: "done", result } }))
      } catch (e) {
        setRows((r) => ({
          ...r,
          [model]: {
            state: "error",
            message: errorText(
              t,
              e instanceof Error ? e : new Error(String(e))
            ),
          },
        }))
      }
    }
    setBusy(false)
  }

  const finished = Object.values(rows).filter(
    (r) => r.state === "done" || r.state === "error"
  )
  const passed = finished.filter(
    (r) => r.state === "done" && r.result.ok
  ).length
  return {
    stream,
    setStream,
    busy,
    run,
    row: (model: string): TestRow => rows[model] ?? { state: "idle" },
    stop: () => {
      stopped.current = true
    },
    tested: finished.length,
    passed,
  }
}

export type ModelTests = ReturnType<typeof useModelTests>

/** The stream switch and, once something ran, how many passed. */
export function TestBar({ tests }: { tests: ModelTests }) {
  const { t } = useTranslation()
  const streamId = useId()
  return (
    <div className="flex items-center gap-3">
      <div className="flex items-center gap-2">
        <Switch
          id={streamId}
          checked={tests.stream}
          disabled={tests.busy}
          onCheckedChange={tests.setStream}
        />
        <Label htmlFor={streamId} className="font-normal">
          {t("upstreams.testStream")}
        </Label>
      </div>
      {tests.tested > 0 && (
        <span className="text-sm text-muted-foreground tabular-nums">
          {t("upstreams.testSummary", {
            passed: tests.passed,
            total: tests.tested,
          })}
        </span>
      )}
    </div>
  )
}

/** The ▶ that tests one model; disabled while a test runs (the status
 * icon beside it shows the spinner). */
export function TestButton({
  tests,
  model,
  label,
}: {
  tests: ModelTests
  model: string
  label?: string
}) {
  const { t } = useTranslation()
  return (
    <Button
      type="button"
      variant={label ? "outline" : "ghost"}
      size={label ? "sm" : "icon-sm"}
      aria-label={t("upstreams.testOne", { model })}
      // Not `disabled`: disabling the focused button drops focus, and the
      // dialog then moves it to its top, scrolling the list there.
      aria-disabled={tests.busy}
      className="aria-disabled:pointer-events-none aria-disabled:opacity-50"
      onClick={() => {
        if (!tests.busy) void tests.run([model])
      }}
    >
      <Play data-icon={label ? "inline-start" : undefined} />
      {label && <span className="sr-only @sm/main:not-sr-only">{label}</span>}
    </Button>
  )
}

/** A finished test's icon, or nothing. */
export function TestIcon({ row }: { row: TestRow }) {
  if (row.state === "running") return <Spinner className="size-4" />
  if (row.state === "done" && row.result.ok)
    return <CircleCheck className="size-4 text-success" />
  if (row.state === "done" || row.state === "error")
    return <CircleX className="size-4 text-destructive" />
  return null
}

/** What a test found, said in a line: works and how fast, or why not. */
function testText(row: TestRow, t: TFunction): string {
  switch (row.state) {
    case "running":
      return t("upstreams.testing")
    case "error":
      return row.message
    case "done":
      return row.result.ok
        ? t("upstreams.testPassed", { time: duration(row.result.latency_ms) })
        : (row.result.error ??
            String(row.result.status ?? t("upstreams.noResponse")))
    default:
      return ""
  }
}

/** A test's status icon: what it found on hover (the reply too), its
 * request log row on click. */
export function TestStatus({ row }: { row: TestRow }) {
  const { t } = useTranslation()
  if (row.state === "idle") return <span className="size-6 shrink-0" />
  const icon = (
    <span className="inline-flex size-6 shrink-0 items-center justify-center">
      <TestIcon row={row} />
    </span>
  )
  const r = row.state === "done" ? row.result : null
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        {r ? (
          <Link
            to="/logs"
            search={{ request: r.request_id }}
            aria-label={`${testText(row, t)} · ${t("upstreams.testLog")}`}
          >
            {icon}
          </Link>
        ) : (
          <span
            role="img"
            aria-label={testText(row, t)}
            tabIndex={0}
            className="inline-flex rounded focus-visible:ring-2 focus-visible:ring-ring"
          >
            {icon}
          </span>
        )}
      </TooltipTrigger>
      <TooltipContent className="max-w-80">
        {testText(row, t)}
        {r?.ok && r.reply && (
          <span className="block truncate opacity-70">“{r.reply}”</span>
        )}
        {r && (
          <span className="block opacity-70">{t("upstreams.testLog")}</span>
        )}
      </TooltipContent>
    </Tooltip>
  )
}

/** Why a test failed, under the model's name; nothing otherwise. */
export function TestOutcome({
  row,
  className,
}: {
  row: TestRow
  className?: string
}) {
  const { t } = useTranslation()
  const failed =
    row.state === "error" || (row.state === "done" && !row.result.ok)
  if (!failed) return null
  const text = testText(row, t)
  return (
    <span
      className={cn("truncate text-xs text-destructive", className)}
      title={text}
    >
      {text}
    </span>
  )
}
