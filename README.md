# Grepple

A desktop search UI for [ripgrep](https://github.com/BurntSushi/ripgrep): one search box, a clean results table,
and a **MuleSoft mode** built for teams that live in Mule flows, YAML and `.properties` files across many cloned repos.

Written in Rust with [egui](https://github.com/emilk/egui). Windows is the primary target. Everything runs locally:
no network access, no telemetry.

> **Status:** early version, written with AI assistance. Expect rough edges, and please open issues.

<!-- Add a screenshot: docs/screenshot.png -->
<!-- ![Grepple](docs/screenshot.png) -->

## Features

**General**
- Search-engine-style home page and results page, with matches streamed live as ripgrep finds them.
- Results table with highlighted matches, selectable columns, sorting, grouping by file, and a "filter within results" box.
- Search options: smart/sensitive/insensitive case, regex or literal, whole word, hidden files, ignore `.gitignore`, globs, file types, result limits.
- Double-click a row to open it in your editor at the right line (VS Code by default, configurable).
- Export the visible rows as Markdown, CSV, TSV or JSON (copy or save).

**MuleSoft mode**
- **Workspace of repos:** point at a folder containing your clones; tick the repos to search. Results show repo and enclosing flow / sub-flow / MUnit test.
- **File scopes:** Flows, MUnit, Config (`.yaml`, `.yml`, `.properties`), DataWeave, API specs, `pom.xml`, `log4j2`, `mule-artifact.json`.
- **Insights:** one-click searches for developers, testers and integration leads (table below).
- **Environment matrix:** compare config keys across `dev` / `qa` / `prod` files side by side; differing values are highlighted.
- **Secret masking:** values of keys such as `password`, `secret`, `token`, `api-key` are masked by default.

### Insights

| Insight | What it answers |
|---|---|
| Schedulers: cron & fixed-frequency | How many schedulers exist, what each runs at per environment (`${…}` resolved), plain-English meaning, estimated runs/day |
| Placeholders resolved per environment | What value each `${key}` has in dev / qa / prod |
| Undefined / partially defined placeholders | Keys missing in some or all env files |
| Flows & sub-flows inventory | Flow names and counts per repo |
| HTTP listeners / HTTP requests | Exposed paths and methods; downstream URLs called |
| Connectors in use | JMS, AMQP, SFTP, DB, Kafka, Salesforce, … per repo |
| Database operations | select / insert / update / delete / stored procedures with config-ref |
| Loggers & log messages | Which flow writes a log line you saw in monitoring |
| Error handlers | on-error-continue / propagate / raise-error and error types |
| Hosts & ports, Timeouts & retries | Connection and resilience settings |
| Hardcoded URLs & IPs | Endpoints written directly in flows, DataWeave or config |
| Plain-text secrets | Credentials set to literal values (not `${…}` or `![encrypted]`) |
| MUnit tests / Ignored MUnit tests | Test inventory and disabled tests |
| Mule runtime & plugin versions | `app.runtime`, `minMuleVersion`, plugin versions across repos |
| API autodiscovery / API IDs | API Manager IDs |
| Commented-out code, TODO / FIXME | Cleanup candidates |

Adding your own insight takes one entry in `src/mule.rs` (a regex, a file scope, and a value extractor).

## Requirements

- Windows 10/11 (other platforms may build but are untested)
- [ripgrep](https://github.com/BurntSushi/ripgrep#installation) on your `PATH` (`rg --version` should work),
  or set the full path in **Options → Search**
- Rust 1.79 or newer, to build from source ([rustup.rs](https://rustup.rs))
- A GPU/OpenGL-capable environment (egui uses OpenGL; some remote desktops and VMs need a software OpenGL fallback)

## Build and run

```powershell
git clone https://github.com/erwinjustvibecodedthis/grepple
cd grepple
cargo run --release
```

The binary is `target\release\grepple.exe`.

## Quick start

1. Start Grepple. On the home page, click **Change folder** and pick the folder that contains your Mule repos
   (or a single repo).
2. Open **⚙ Options → Scope** to choose repos and file types, or leave the defaults.
3. Type a query and press Enter, or open **⚡ Insights** and press ▶ on one of them.
4. Click a repo or value chip in the **Summary** to narrow down; right-click a row for more actions.
5. Use **Compare environments** to see config keys per environment.

Example searches:

| Goal | How |
|---|---|
| How many cron schedulers do we have, and how often do they run? | ⚡ Schedulers: cron & fixed-frequency, then read the Summary |
| Why does it work in dev but not prod? | ⚡ Undefined / partially defined placeholders |
| What differs between qa and prod? | Compare environments, tick "Only keys that differ" |
| Which flow logs "Order failed"? | ⚡ Loggers, filter by text, or search the phrase with the Flows scope |

## Settings

Saved automatically when you search, in `%APPDATA%\Grepple\settings.json`: workspace folder, scopes, disabled repos,
ripgrep path, editor command, theme, and the secret-masking flag.

The editor command is a template; `{path}`, `{line}` and `{col}` are replaced. Examples:

```text
code --goto "{path}:{line}:{col}"
idea64.exe --line {line} "{path}"
notepad++ -n{line} "{path}"
```

## How it works

Grepple starts `rg --json`, parses its output, and shows matches as they arrive. In MuleSoft mode it passes your selected
repos and scope globs to ripgrep, then enriches each match locally:

- The enclosing flow is found by scanning the XML file around the match.
- For insights, a regex pulls out a "Value" and "Info" per hit.
- Placeholders are resolved from an index of every `.yaml` / `.yml` / `.properties` file under `src/main/resources`
  of each repo. Environment names come from file names (`config-dev.yaml` → `dev`, `config.yaml` → shared default).

## Limitations

- Heuristic, not a Mule parser: it reads XML with regular expressions, so unusual formatting can be missed.
- Only `src/main/resources` is read for properties (and `api/` folders are skipped). Properties supplied elsewhere
  (CloudHub settings, `mule.env`, `pom.xml`, secure-property files) show as undefined.
- YAML lists are flattened as `key[0]`; multi-document YAML files are skipped.
- Cron estimates cover common Quartz patterns. Unusual expressions show as "could not estimate".
- Secret masking is key-name based. It reduces accidental exposure (screen sharing, exports) but is not a guarantee.
  Turn masking off only when you need to.

## Security and privacy

- Fully local: Grepple makes no network requests and sends nothing anywhere.
- It reads your repo files read-only; it never modifies them.
- "Open in editor" and "Show in Explorer" run a command built from your template and the file path through
  `cmd /C`. Only use editor templates you trust. File names containing `%` may be expanded by `cmd`.
- Report security problems privately through GitHub's *Security → Report a vulnerability*.

## Contributing

Issues and pull requests are welcome.

```powershell
cargo fmt
cargo clippy --all-targets
cargo run --release
```

Ideas that would help: a fuzzed/unit-tested cron analyzer, custom user-defined insights loaded from a file,
a Mule-aware XML parser instead of regexes, unused-property detection, and CI releases.

## License

[MIT](LICENSE). Third-party notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Grepple is an independent project and is not affiliated with or endorsed by Salesforce, MuleSoft, or Google.
