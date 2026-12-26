# Contributing

Thanks for considering a contribution. This project is small on purpose.

## Getting started

```sh
git clone https://github.com/niels-emmer/tuya-mcp
cd tuya-mcp
cargo test
cargo clippy --all-targets -- -D warnings
```

No hardware is needed for the test suite: the MCP tool surface runs against a fake
transport (`tests/mcp.rs`), and DP/import/store logic is unit-tested.

## Adding a tool

1. Add the schema to `list_tools` in `src/mcp.rs`.
2. Parse arguments in `run_tool` (typed helpers: `req_str`, `opt_str`, `opt_bool`, …).
3. Add an audit `(target, detail)` entry in `audit_target_detail` — identifiers and
   field names only, never values or keys.
4. Implement the operation in `src/service.rs` through the `TuyaBackend` trait.
5. Test it in `tests/mcp.rs` (success, validation error, unknown device).
6. Update the README tool table and `docs/ARCHITECTURE.md` if the shape changed.

## Rules that are not negotiable

- **Secrets never leave the store**: local keys and the bearer token are never logged,
  serialized, audited, or included in tool output.
- **No cloud calls at runtime.**
- **No new dependency without a reason**: prefer the standard library or an existing
  dependency. New crates must be OSI-licensed (MIT/Apache-2.0 etc.), maintained, and
  listed in `THIRD_PARTY.md`.
- **Docs are part of done**: a change that alters a fact in `README.md` or `docs/`
  updates it in the same change.
- **Match the existing style**: comments explain *why*, error messages say what to do
  next.

## Pull requests

- Keep PRs focused; one concern per PR.
- Describe what changed, why, and how you verified it (commands + observed output).
- CI must be green: fmt, tests, clippy `-D warnings`, release build, `cargo audit`.
- Security-relevant changes (auth, input handling, network exposure) get a human
  review before merge.

## Reporting bugs and requesting features

Open an issue. For security issues, do **not** open an issue — see
[SECURITY.md](SECURITY.md).

## License

By contributing you agree your contributions are licensed under the MIT License.
