# AgentHome

Rustban írt TUI előre definiált Claude Code agentek kezelésére. Minden agentnek saját
szerepe (role), MCP szerverei, skilljei és munkamappája van, és a saját tmux sessionjében fut.

## Követelmények

- tmux 3.x
- Claude Code (`--append-system-prompt`, `--mcp-config`, `--strict-mcp-config`, `--plugin-dir`)
- Linux / macOS, Rust 1.85+ (edition 2024)

## Telepítés

```sh
cargo install --path .
mkdir -p ~/.config/agenthome
cp examples/agents.toml ~/.config/agenthome/agents.toml   # majd szerkeszd
```

## Használat

```
agenthome                       # TUI
agenthome list                  # agentek állapottal, konfighibákkal
agenthome start backend         # indítás tmuxban
agenthome start backend --dry-run   # csak kiírja a claude parancsot
agenthome stop backend
agenthome attach backend
agenthome edit backend          # editor az agent mappájában
agenthome --config <fájl> ...   # másik konfig
```

TUI billentyűk: `j`/`k` vagy nyilak mozgás, `s` indít, `x` leállít (y/n), `r` újraindít
(konfig újraolvasással), `Enter` csatlakozik, `e` editor, `R` konfig újratöltés, `q` kilép.
Kilépéskor az agentek tovább futnak; a TUI újraindításkor megtalálja őket.

Csatlakozás: tmuxon belül `switch-client`, kívül a TUI felfüggeszti magát, és `prefix d`
(leválás) után visszatér.

## Mit kap az agent indításkor

| Mit | Hogyan |
|---|---|
| Role | `--append-system-prompt "<role>"` |
| MCP | generált `mcp.json` → `--mcp-config=<fájl>` (+ `--strict-mcp-config`, ha `strict_mcp = true`, ez az alap) |
| Skillek | generált plugin mappa, `skills/` alatt symlinkekkel → `--plugin-dir <mappa>` |
| Munkamappa | `tmux new-session -c <workdir>` |
| Egyéb | `--model`, `--permission-mode`, `-n <név>`, `extra_args` |

A generált fájlok helye: `~/.local/state/agenthome/<agent>/` (`$XDG_STATE_HOME`), minden
indításkor újragenerálva. A skill plugin neve `agenthome-<agent>`, így a skillek
`agenthome-<agent>:<skill>` néven jelennek meg a Claude Code-ban.

## Fejlesztés

```sh
cargo test
cargo clippy
```

Modulok: `config.rs` (konfig + ellenőrzés), `launch.rs` (fájlgenerálás, claude parancs,
start/stop), `tmux.rs`, `editor.rs`, `app.rs` (állapot, billentyűk), `ui.rs` (kirajzolás).
