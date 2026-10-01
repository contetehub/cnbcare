# frontend

Stage A only generates TypeScript types from the BE OpenAPI file. Package E scaffolds the Next.js
app (App Router, TS, Tailwind) around this folder and keeps the generator script.

```
pnpm install
pnpm run gen:types     # ../backend/apps/api/openapi.json -> src/lib/api/schema.d.ts
pnpm run check:types   # tsc --noEmit
```

`src/lib/api/schema.d.ts` is generated and committed; never edit it by hand. Regenerate with
`make types` (from `pema-agent/`) after any BE contract change.
