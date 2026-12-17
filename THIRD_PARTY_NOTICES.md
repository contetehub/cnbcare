# Third-party notices

CNB Agent is a derivative work of two MIT-licensed projects. Their copyright notices and
permission notices are reproduced below as the MIT license requires. Nothing in this repository adds any
restriction on top of them.

## 1. zalo-agent (derivative work)

* Source: https://github.com/vuhai2002/zalo-agent, version 0.3.1, commit `bf154de68335e73073c2b6913c731be22ca3d0e6`.
* Relationship: the Rust backend under `backend/rust/` (with plugin manifests and UI assets under
  `backend/apps/agent/`) re-implements the core architecture inspired by the TypeScript `src/` of zalo-agent
  (channels, middleware, agent loop, persona, tools, conversation and memory, knowledge base, scheduler,
  token accounting, configuration), and the TanStack Start frontend under `frontend/` re-implements the
  features of its React dashboard (`web/`).
* Changes: re-implemented in Rust (`axum`, `sqlx`) and TypeScript (TanStack Start, Vite, Bun), SQLite to
  PostgreSQL (`pgvector` added), custom Rust LLM/tool loop, and modular plugins, case engine, and policy
  profiles added. The upstream repository is not modified.

```text
MIT License

Copyright (c) 2026 Vu Van Hai

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## 2. zca-js

* Source: https://github.com/RFS-ADRENO/zca-js (npm package `zca-js` 2.1.2, the version pinned by zalo-agent).
* Relationship: not translated and not vendored in the Rust backend. It is used as an unmodified npm
  dependency by the optional Bun bridge `connectors/zalo/bridge/` that drives a personal
  Zalo account. zca-js is an UNOFFICIAL, reverse-engineered client; using it can get the account locked
  (see the bridge README).

```text
MIT License

Copyright (c) 2024 - 2025 RFS-ADRENO, truong9c2208, JustKemForFun

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## 3. Other dependencies

Rust crates and JavaScript/TypeScript packages are installed from crates.io and the npm registry under
their own licenses (see `backend/rust/Cargo.lock`, `connectors/zalo/rust/Cargo.lock`, and the `bun.lock`
files of `frontend/`, `connectors/zalo/bridge/`, and the plugins). Fonts, logos and artwork of zalo-agent
are NOT copied.
