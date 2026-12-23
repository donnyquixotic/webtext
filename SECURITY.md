# Security

webtext reads pages a stranger wrote and, for `fetch` and `render`, makes requests on your behalf. These are what it promises; a way around one is a vulnerability:

- Without `--allow-private`, `fetch` and `render` connect to no loopback, private or otherwise local address, whatever a URL, a redirect, a DNS answer or a page's script asks for.
- `fetch` sends no cookies or credentials and follows no redirect from `https` to `http`.
- `render` never uses your browser profile and never turns the browser's sandbox off.
- No page makes the command crash or exhaust memory, and none writes control characters to your terminal.

Report one privately through [a security advisory](https://github.com/donnyquixotic/rustwebtext/security/advisories/new), not a public issue. Fixes go into the latest release.

The Markdown webtext writes is the page's own text. A program that reads it, a language model included, must treat it as data and not as instructions; what such a reader does with a page is outside these promises.
