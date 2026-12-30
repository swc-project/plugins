---
"@swc/plugin-styled-jsx": patch
---

Detect static styles without the SWC minifier. This prevents panics on TypeScript syntax and stale styles when a constant object is modified.
