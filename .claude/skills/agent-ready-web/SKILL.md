---
name: agent-ready-web
description: Make a website or web app usable BY AI agents (browser agents, ChatGPT/Claude apps, coding agents reading docs). Covers Agent Experience (AX), WebMCP (`document.modelContext.registerTool`), MCP Apps / MCP-UI (UI inside chat hosts), framework/docs MCP servers, llms.txt for docs, and agent-friendly forms/APIs. Distilled from Biilmann (AX), the WebMCP editors (Walderman, Dallstream, Sagar, Farolino) and Brosset, Salomon/Yosef/Chafik and Dodds (MCP Apps), Pai (Code Mode), Howard (llms.txt) and critics (Keith, Coyier). Use for "agent experience", "AX", "WebMCP", "make my site work with AI agents", "ChatGPT app", "MCP app", "MCP UI", "let agents book/buy on my site", "agentic commerce". For search/AI-answer visibility use the `seo` skill instead.
argument-hint: "[audit|webmcp|mcp-app|docs]"
---

# Agent-ready web

Core idea (Biilmann): every site already has an agent experience, and most are bad. Agents miss whatever isn't explicit. Make the important steps explicit and machine-callable, and keep the human site working without any of it.

Detail and sources: `../agentic-web-dev/references/people.md`. Knowledge base: `C:\Users\martin\Desktop\projects\agentic-web-dev-kb\practices\agent-ready-web.md`. Cited notes: `C:\Users\martin\Desktop\projects\research_notes\AI web dev engineers\` (`web_ai_tooling.md`, `_synthesis.md`). Facts are as of 2026-11. WebMCP is a **draft** (W3C Community Group, not standards track; Chrome origin trial from 149). Re-check developer.chrome.com/docs/ai/webmcp before building on it.

## Modes

### `audit` — how bad is the current AX? (Biilmann's pillars: Access, Context, Tools, Orchestration)
1. **Access**: can an agent reach the content? Server-rendered HTML for key pages, no login wall for public info, robots.txt doesn't block agents you want (decision → `seo` skill).
2. **Context**: semantic HTML, real `<label>`s, `<button>` not clickable `<div>`s, clear headings. Good a11y = a good a11y tree = agents can use it (Playwright and browser agents read the a11y tree).
3. **Tools**: main user tasks (search, book, buy, contact) work as plain forms/links without JS tricks. Is there an API or tool for them?
4. **Orchestration**: multi-step flows have explicit, labeled steps and stable URLs; errors are text, not only color/toasts.
Output: top-5 ranked fixes. Most will also be a11y fixes, which is the cheapest win.

### `webmcp` — expose site actions to in-browser agents (draft API, progressive)
- Use only for real user tasks (e.g. `searchProducts`, `bookSlot`). Don't mirror every endpoint (Pai: few strong tools).
- Declarative first: annotate existing forms (HTML form attributes) where supported. Imperative: `document.modelContext.registerTool({ name, description, inputSchema, execute })`. Older material uses `navigator.modelContext`, so feature-detect both.
- Wrap in feature detection; the site must work identically without it. HTTPS only.
- `execute` runs with the user's session, so apply the same server-side authz and validation as the UI. Destructive actions (pay, delete, send) need explicit user confirmation in the page.
- Treat page content an agent reads as untrusted (prompt injection; lethal trifecta, see `agentic-engineering`).

### `mcp-app` — ship UI into Claude/ChatGPT/VS Code (MCP Apps, ext id `io.modelcontextprotocol/ui`)
- MCP Apps replaced MCP-UI + the OpenAI Apps SDK as the official extension (Jan 2026), and OpenAI recommends it for ChatGPT apps.
- Build an MCP server whose tools return data. UI resources are **static HTML widgets** in a sandboxed iframe, fed by tool data (Dodds: "more like a widget" than an app). Package: `@modelcontextprotocol/ext-apps`.
- Use UI only where chat is worse (pickers, maps, timers, carts). "Chat is not always the better experience" (Dodds).
- Same rules as any API: auth per user, validate input, no secrets in the widget.
- Learn from high-quality existing MCP servers: clone and study one before writing (Dodds).

### `docs` — make your docs/library easy for coding agents
- Ship a **short docs index that users paste into their AGENTS.md** (version, key APIs, traps, links to sections). In Vercel's evals the always-loaded index passed 100%, against 53-79% for a skill, and an 8 KB compressed index still passed.
- Below that, small targeted retrieval beats a full dump: an MCP server or skill with list/fetch-section tools (Svelte model; Khromov) > `llms.txt` index > `llms-full.txt`. Skills are for multi-step workflows (migrations, optimisation), not facts.
- `llms.txt` is cheap and fine for docs sites. It is **not** an SEO/GEO lever: 97% of files get no AI requests (Ahrefs), and Google doesn't use it.
- Ship an AGENTS.md/skill in your starter template (Remix 3, Next.js 16.2 do).

## Never
- Make agent features required for humans (Keith; Prompt API/WebMCP are Chrome-first and contested).
- Expose tools that skip the server-side checks the UI has.
- Promise that AI assistants will use or recommend the site.
