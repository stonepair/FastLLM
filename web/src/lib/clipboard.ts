/** Copy text on HTTPS and on deployments without the Clipboard API. */
export async function copyTextToClipboard(text: string, trigger: HTMLElement) {
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(text)
      return true
    } catch {
      // Clipboard permissions can be denied even when the API is available.
    }
  }

  const doc = trigger.ownerDocument
  const previousFocus = doc.activeElement
  const input = doc.createElement("textarea")
  input.value = text
  input.readOnly = true
  input.tabIndex = -1
  input.style.cssText =
    "position:fixed;top:0;left:0;opacity:0;pointer-events:none"
  // Keep the selectable field inside the dialog's focus trap.
  const container = trigger.closest('[role="dialog"]') ?? doc.body
  container.append(input)
  try {
    input.focus({ preventScroll: true })
    input.select()
    return doc.execCommand("copy")
  } catch {
    return false
  } finally {
    input.remove()
    if (previousFocus instanceof HTMLElement)
      previousFocus.focus({ preventScroll: true })
  }
}
