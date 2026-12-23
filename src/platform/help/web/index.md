# Web pages (TSX)

A page is a TSX file in the project, rendered to HTML on the server and
hydrated in the browser. A pipeline serves it:

```
| trigger.webhook --route /posts/:slug --method GET
| sekejap.query.run --param "1={{ $trigger.params.slug }}" -- "SELECT * FROM posts WHERE slug = $1"
| web.response.send --template pages/post.tsx
```

The payload that reaches `web.response.send` is the page's `input`. Save the file
with `file_write`; the next request renders the new file — there is no build
step. Paths are relative to the project's source root, which is the repository
root unless `zebflow.yaml` sets `spec.layout.source`.

---

## Import rules

**Every file imports what it uses, from `"zeb/react"`.** Entry pages and
component files alike. There is one door: `react`, `preact`, a bare package
name such as `"lodash"` and a relative path are refused at compile time.
`npm:`, `jsr:`, `node:` and `http(s):` specifiers are not refused, but they
are not bundled either: the compiler passes them through unresolved, so a
page must not depend on one (`help("web/custom-scripts")` rule 6). A script
from a CDN goes in `page.head.scripts` (below) and the page reads what it
puts on `window` once it has loaded.

```tsx
import { useState, useEffect, cx } from "zeb/react";
import { Button } from "zeb/ui/button";            // component library, no install
import PostCard from "@/components/post-card";     // your own file: always @/, never ../
import "@/globals.css";                            // the project's theme tokens
```

- A hook used without an import is refused: `'useState' is used but not imported`.
- `@/` is the source root. Relative imports are refused — the compiler would
  resolve one but not carry it into the bundle.
- The compiler inlines every imported file into **one flat bundle per page**.
  Two consequences: a component must import its own names (it never inherits
  the page's), and two files may not export the same name onto one page
  (`RWE_BUNDLE_NAME_COLLISION`). A component's non-exported top-level names
  are renamed per file, so they never collide. The page's own are not: a
  page may not declare a top-level name that a file it imports, however
  deep, exports. A page with its own `signOut` that also pulls in a file
  exporting `signOut` is refused; the same `signOut` inside a component is
  fine.
- CSS: `import "@/globals.css"` and `import "@/styles/x.css"` work; a directory
  import loads its `index.css`; duplicates are loaded once.

What `zeb/react` exports: `help("web/hooks")`. What is refused and why:
`help("web/custom-scripts")`.

---

## Page file shape

```tsx
// pages/post.tsx
import { useState } from "zeb/react";
import { Button } from "zeb/ui/button";
import "@/globals.css";

export default function Post(input) {
  const post = input.query?.rows?.[0];
  const [liked, setLiked] = useState(false);
  return (
    <main className="mx-auto max-w-2xl p-8">
      <h1 className="text-3xl font-bold">{post?.title}</h1>
      <Button variant="outline" onClick={() => setLiked(!liked)}>{liked ? "Liked" : "Like"}</Button>
    </main>
  );
}

export const page = {
  head: { title: "Post", description: "One post" },
  html: { lang: "en" },
  body: { className: "bg-background text-foreground" },
};

// Optional: config that depends on the data. Merged over `page`.
export function getPage(input) {
  const post = input.query?.rows?.[0];
  return { head: { title: post?.title, og: { title: post?.title, image: post?.cover } } };
}
```

`page.head` fields, each optional:

| Field | Output |
|---|---|
| `title`, `description`, `themeColor`, `robots`, `canonical`, `manifest` | the matching `<title>`, `<meta>` or `<link>` |
| `icons` | `[{ rel, href, type?, sizes? }]` → `<link>` tags (favicons, apple-touch-icon) |
| `links` | `[{ rel, href, type?, sizes?, media?, crossorigin? }]` → `<link>` tags — a stylesheet the page needs |
| `scripts` | `[{ src, defer?, async?, nomodule?, type?, crossorigin?, integrity?, referrerpolicy? }]` → `<script>` tags |
| `og` | `{ title, description, image, url, type, siteName, locale }` → `og:*`. **Defaults**: `og.title` ← `title`, `og.description` ← `description`, `og.url` ← `canonical` or the page's URL, `og.type` ← `website` — set only what differs |
| `twitter` | `{ card, title, description, image, site, creator }` → `twitter:*`; `card` defaults to `summary_large_image` when there is an image |
| `titleSuffix` | appended to `<title>` (`" — RESEARCHSITE"`); set once in the shell's page config; a title equal to the site name takes none |
| `jsonld` | an object or an array of objects → one `<script type="application/ld+json">` each, serialised and escaped by the renderer (`{ "@context": "https://schema.org", "@type": "Person", … }`) |
| `alternates` | `{ en: "/x", id: "/id/x", "x-default": "/x" }` → `<link rel="alternate" hreflang>` per entry |
| `extra` | a raw HTML string appended to `<head>`, unescaped |

**URLs are made absolute for you.** `canonical`, `og.url`, `og.image`,
`twitter.image` and `alternates` written as `/path` come out as
`https://<the host the request came in on>/path`, so the same page is right
in dev and in production and the project never stores its address
(`docs/contracts/addressing.md`, `discoverability.md`).

`html.lang` and `body.className` set the two outer elements. Use
`className`, never `class`.

---

## `input` — data from the pipeline

`input` **is** the payload the previous node produced, with the request
context merged in at the top level (never overwriting a key the pipeline set):

| Key | Value |
|---|---|
| `route` | the path the visitor asked for (`/book` on the project's host) |
| `params` | route parameters (`/posts/:slug` → `{ slug }`) |
| `query` | parsed query string; `search` is the raw `?…` string |
| `headers` | request headers — **server render only** |
| `auth` | the verified token's public claims, when the trigger had `--auth-*` |

So after `sekejap.query.run`, `input.query.rows` is the result; after `script -- "return { base: '/x' }"`,
`input.base` is `/x`. There is no `input.state` or `input.request` wrapper.

**The browser never receives the request.** The page's hydration state
(`<script id="__rwe_payload">`) leaves out `headers`, cookies, and every
trigger envelope's `headers`, `cookies` and `auth` (`input.webhook.headers`,
`input.webhook.auth`). The server render still sees them, so a component that
prints a header renders it into the HTML once — but in the browser the value
is gone. A value the page needs in the browser is copied into a key of its own
upstream (`javascript.script.run -- "return { lang: input.webhook.headers['accept-language'] }"`
→ `input.script.lang`). `accept-language` is not a default header: the
project allows it first (`headers.allow`, `help("pipeline")` § Which headers arrive).

Server data comes from `input`. Client state is `useState` (local) or
`usePageState("key", default)` (shared across the page's components). See
`help("web/hooks")`.

Form events are React's: `onChange` on an `<input>` or `<textarea>` fires on
every keystroke, so a live search or a controlled field updates as it is typed.
On a checkbox, radio, file input or `<select>` it fires when the choice
changes. Save on `onBlur` or the form's `onSubmit`, never on a text field's
`onChange` — that is one request per keystroke.

```tsx
<input value={q} onChange={(e) => setQ(e.target.value)} />        {/* per keystroke */}
<input defaultValue={title} onBlur={(e) => save(e.target.value)} /> {/* once, on leaving */}
```

---

## Hydration

Every page is rendered on the server and hydrated in the browser. To defer a
subtree, put `hydrate` on its element:

```tsx
<section hydrate="onview">…</section>      {/* hydrates when scrolled into view */}
<section hydrate="oninteract">…</section>  {/* hydrates on first click or focus */}
<section hydrate="off">…</section>         {/* server HTML only, never hydrates */}
```

A page with no browser code at all says so in its config, and then carries no
client program and no page state, only its server HTML:

```tsx
export const page = { hydrate: "off", head: { title: "Notes" } };
```

Its `<Link>`s are plain links, and hooks such as `useState` do nothing in the
browser. Generated sites (`web.site.generate --path`) gain the most: the
program is about 60 KB a page.

Navigation between pages of the project is client-side through `<Link>` and
`useRouter()`: the next page is fetched and swapped in without a full reload.

---

## Analytics (Google Analytics 4)

Set it in Studio → Settings → Addressing → Google Analytics, saved to
`zebflow.yaml`:

```yaml
rwe:
  analytics:
    google: G-TEST12345              # the project tag
    hosts:
      lagu.example.com: G-TEST67890  # this domain's own tag
      "*.example.org": ""            # no tracking on its subdomains
```

Every page the project renders, live or written by `web.site.generate`,
carries this table in one inline script. The visitor's browser picks the tag
from the address it is on: the domain's own entry, then a `*.` entry, then the
project tag; `""` means none. Test addresses never send: `localhost`,
`*.localhost`, `127.0.0.1`, `[::1]` and `.internal` names. Any public domain
works, even one that only serves a copied generated site. It does not matter
what Host the office sees behind a proxy. Generated sites carry the table they
were built with, so rebuild them after a change. An id that is not `G-` and 4
to 20 capital letters or digits, or a key that is not a lower-case domain, is
refused when saved. Studio's own pages never carry analytics.

Page views after a client-side navigation are counted by GA4's enhanced
measurement (page changes based on browser history events), because the
router moves with `history.pushState`.

Parameters for the page view go in `head.analytics`, for example a content
group. Names are `[a-z][a-z0-9_]`, at most 40 characters; values are a string,
number or boolean; strings are cut to 100 characters; at most 25 keys.

```tsx
export const page = { head: { title: "Albums", analytics: { content_group: "albums" } } };
```

A docs site (`web.site.generate --from`) sets `content_group` to the book's
folder name (`--from guides/physics` → `physics`) unless its template sets one.

Track a behaviour with two attributes, nothing else:

```tsx
<button data-track="song_play" data-track-song={song.id}>Play</button>
<section data-track="chapter_view" data-track-on="view" data-track-chapter="one">…</section>
```

A click on the button, or inside it, sends `gtag('event', 'song_play', { song: "…" })`.
With `data-track-on="view"` the event is sent once, when half of the element is
on screen, instead of on a click; elements added later (after a client-side
navigation) are watched too. Event and parameter names are `[a-z][a-z0-9_]`,
at most 40 characters (`data-track-song_id`, never `data-track-song-id`);
others are skipped. Values are cut to 100 characters. Both work on pages with
`hydrate: "off"` and on generated sites.

Enhanced measurement already records scrolls, outbound clicks, file
downloads, site search and form interactions; do not add `data-track` for those.

Events that happen on the server (a payment confirmed, a form handled) go to
GA4's Measurement Protocol from a pipeline. Keep the API secret in a
`secure_request` credential, here `ga4-measurement`:

```json
{
  "request": {
    "method": "POST",
    "url": "https://www.google-analytics.com/mp/collect?measurement_id=G-TEST12345&api_secret=<API_SECRET>",
    "headers": { "Content-Type": "application/json" },
    "body": "{\"client_id\":\"<CLIENT_ID>\",\"events\":[{\"name\":\"sign_up\"}]}"
  },
  "variables": [{ "name": "CLIENT_ID", "required": true }],
  "secrets": { "API_SECRET": "…" }
}
```

```
| trigger.webhook --route /api/signup --method POST | http.response.fetch --credential ga4-measurement --argument "CLIENT_ID={{ input.webhook.body.client_id }}"
```

`client_id` is the visitor's GA client id (the `_ga` cookie, or
`gtag('get', 'G-TEST12345', 'client_id', …)` sent up by the page).

---

## Verify a page

A component that throws during server render is replaced by
`<!-- RWE component error: … -->` **and the response is still 200**. After
writing a page or a component it imports:

1. `file_write` (a save evicts every compiled page that inlined the file; if
   something still looks old, `POST /api/projects/{o}/{p}/rwe/cache/clear`).
2. Fetch the page and search the body for `RWE component error`.
3. Open it in a browser; a console error means hydration failed even though
   the server HTML looked right.

---

## MCP workflow

```
file_create   kind=page  name=post  parent_rel_path=pages    → pages/post.tsx scaffold
file_write    rel_path=pages/post.tsx  content="..."
pipeline_register  … | web.response.send --template pages/post.tsx
pipeline_activate
```

Reusable TypeScript lives in `scripts/*.ts` (`file_create kind=script`) and is
imported with `@/scripts/<name>`; see `help("web/custom-scripts")`.

---

## Further reading

- `help("web/hooks")` — everything `zeb/react` exports; `usePageState`, `useRouter`, `Link`, `cx`
- `help("web/ui")` — zeb/ui: the shadcn component set, the editor, clone-to-own
- `help("web/editor")` — rich text: the editor's extensions (callout, table, figure, embed, mention, citation), writing your own, server-rendered HTML
- `help("web/tailwind")` — the Tailwind subset, theme tokens, `tw-variants`
- `help("web/libraries")` — `zeb/*` runtime libraries: d3, deckgl, codemirror, markdown, pdf, prosemirror, threejs, graphui, rooms, world
- `help("web/browser-modules")` — a folder of real browser modules for large client code (a game, an editor): one script per entry, names per file, loaded on demand, never run on the server
- `help("web/workers")` — run project TypeScript off the page's thread: `import w from "@/….worker.ts"`, then `new Worker(w, { type: "module" })`
- `help("web/project-libraries")` — the project's own library: npm packages and its own code, built by zeb-bundler, uploaded, imported as `site-a-lib/<entry>`
- `help("web/custom-scripts")` — `.ts` modules and the compiler's refusals
- `help("web/design-system")` — the platform's own theme and component conventions
