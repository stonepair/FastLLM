import { afterEach, describe, expect, it, vi } from "vitest"

import { copyTextToClipboard } from "./clipboard"

afterEach(() => vi.unstubAllGlobals())

describe("copyTextToClipboard", () => {
  it("uses the Clipboard API when available", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal("navigator", { clipboard: { writeText } })
    const trigger = {} as HTMLElement

    await expect(copyTextToClipboard("example", trigger)).resolves.toBe(true)
    expect(writeText).toHaveBeenCalledWith("example")
  })

  it.each([true, false])(
    "cleans up after the HTTP fallback returns %s",
    async (success) => {
      class Focusable {
        focus = vi.fn()
      }
      const previousFocus = new Focusable()
      const input = {
        style: {},
        focus: vi.fn(),
        select: vi.fn(),
        remove: vi.fn(),
      }
      const dialog = { append: vi.fn() }
      const doc = {
        activeElement: previousFocus,
        createElement: vi.fn(() => input),
        execCommand: vi.fn(() => success),
      }
      const trigger = {
        ownerDocument: doc,
        closest: vi.fn(() => dialog),
      } as unknown as HTMLElement
      vi.stubGlobal("navigator", {})
      vi.stubGlobal("HTMLElement", Focusable)

      await expect(
        copyTextToClipboard("example\ncommand", trigger)
      ).resolves.toBe(success)
      expect(trigger.closest).toHaveBeenCalledWith('[role="dialog"]')
      expect(dialog.append).toHaveBeenCalledWith(input)
      expect(input).toHaveProperty("value", "example\ncommand")
      expect(input.select).toHaveBeenCalledOnce()
      expect(doc.execCommand).toHaveBeenCalledWith("copy")
      expect(input.remove).toHaveBeenCalledOnce()
      expect(previousFocus.focus).toHaveBeenCalledWith({ preventScroll: true })
    }
  )
})
