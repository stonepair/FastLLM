export function quotePosixShell(value: string) {
  return "'" + value.replaceAll("'", "'\\''") + "'"
}
