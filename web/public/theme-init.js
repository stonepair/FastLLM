// Run before the app is loaded. Keep the storage key and default in sync with ThemeProvider.
(() => {
  let theme
  try {
    theme = localStorage.getItem("theme")
  } catch {
    // If storage is unavailable, follow the system preference.
  }
  if (theme !== "dark" && theme !== "light") {
    theme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"
  }
  document.documentElement.classList.add(theme)
})()
