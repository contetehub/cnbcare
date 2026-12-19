# CNB Agent UI

The dashboard shares design tokens and components from `src/ui`.

## Tokens

- `tokens.css` is the source: a Tailwind v4 `@theme static` block (light values) and a `.dark` block (colour
  overrides only). Components use the names (`bg-surface`, `text-ink-soft`, `border-line`, `rounded-card`,
  `text-body`, `wide:grid-cols-4` ...), never hex values; `tokens.test.ts` fails on a hard-coded colour in the kit.
- `tokens.json` is generated from it: `bun run tokens` (`bun run tokens --check` fails when it is stale; the unit test
  does the same). `tokens.schema.json` is its JSON Schema.
- Groups: `color.light` / `color.dark` (overrides), `radius`, `shadow`, `text` (px), `space` (px), `layout` (px),
  `breakpoint` (rem), `z`, `font`. A name is the CSS variable without its group prefix:
  `--color-brand-500` is `color.light["brand-500"]`.
- KMP: read `tokens.json`, map `color.light` to the light `ColorScheme` and overlay `color.dark` for dark;
  `radius`/`text`/`space`/`layout` are logical pixels (dp/sp); `shadow` and `breakpoint` are web-only hints.
- Status colours come in triples (`success`, `success-soft`, `success-line`, same for `info`, `warning`, `danger`):
  text/icon, background, border. Always show the status as words too.
- Contrast of the text pairs is asserted in both modes (WCAG AA 4.5:1).

## Kit

`AppShell` (frame), `Sidebar`, `TopBar`, `Workspace` + `PageHeading`, `Card`, `Tile`, `TableShell` (re-export of the
dashboard table), `Tabs` (`segmentedOnPhone` shows equal pills with `shortLabel` below `lg`) + `TabPanel`,
`Badge`, `Button` + `buttonClass` (primary, secondary, danger, danger-solid,
quiet), `Field` + `FIELD_CONTROL_CLASS` / `FIELD_BASE_CLASS`, `Dialog`, `Sheet`, `EmptyState`,
`GuardedLink` (asks before leaving unsaved changes). Examples of all of them: `/dev/kit` (development only; a
production build answers 404). The data-bound shell that fills the slots is
`components/admin/layout/app-shell.tsx`.

## Menu

`lib/nav.tsx` builds the sidebar group “Agent”: one entry per page of the agent (overview, chat sessions,
trace, cases, token, quick connect, model, settings, tools, plugins) and one per plugin that declares a
`section`. The sidebar shows them to accounts with the `admin.agents` permission. Plugin and connector pages open inside the dashboard.

## Restyle status (U1)

Every existing route sits on the kit through the shared pieces: `PageHeader` is `PageHeading`, `SectionCard` is
`Card`, the dashboard `Badge` maps its tones onto the kit `Badge`, `Notice`, `FilterChip`, `PrimaryButton` and
`SecondaryButton` use the status tokens and `Button`. Colours are tokens
only (the Tailwind palette classes `red-*`, `amber-*`, `emerald-*`, `slate-*` and the `dark:` variants that went
with them are gone; the `.dark` block of tokens.css carries the dark values). Font sizes are the token scale
(`text-eyebrow` 10, `text-micro` 11, `text-label` 12, `text-small` 13, `text-body` 14, `text-body-lg` 15,
`text-section` 16, `text-subtitle` 20, `text-title` 25, `text-metric` 27, `text-page` 30).

`gc-card`, `gc-tile` and `gc-input` in `globals.css` are compatibility aliases for `components/admin/**`.
