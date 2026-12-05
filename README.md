# AgentHome

Rustban írt TUI előre definiált Claude Code agentek kezelésére. Minden agentnek saját
szerepe (role), MCP szerverei, skilljei és munkamappája van, és a saját tmux sessionjében fut.

## Konfig szerkezete

```
~/.config/agenthome/projects.toml     [settings], [[project]]
  └─ <projekt>.toml                   [[repo]] lista (név + útvonal)
~/.config/agenthome/agents.toml       [[type]] agent-típusok, [mcp.*], [skills]
~/.local/state/agenthome/agents.json  a létrehozott agentek (típus + repó + név), a program kezeli
```

Az agentet a TUI-ban hozod létre (repón `a`: típus, név, első prompt, mint `claude "prompt"`; a prompt lehet üres), vagy CLI-ből:
`agenthome add shop/backend --type dev [--name x]`; törlés: `d` / `agenthome rm shop/backend/dev`.
Az `E` az `agents.toml`-t nyitja az editorban (mentés után `R`).

Relatív útvonalak: a projektfájl a `projects.toml`-hoz, a repók a projektfájlhoz, a `role_file` és
a skillek az `agents.toml`-hoz képest. Az agent azonosítója `projekt/repo/agent`, a tmux session
neve `agenthome-projekt-repo-agent`; a munkamappa a repó útvonala.
Példák: `examples/projects.toml`, `examples/project.toml`, `examples/agents.toml`.

## Követelmények

- tmux 3.x
- Claude Code (`--append-system-prompt`, `--mcp-config`, `--strict-mcp-config`, `--plugin-dir`)
- Linux / macOS, Rust 1.85+ (edition 2024)

## Telepítés

```sh
cargo install --path .
mkdir -p ~/.config/agenthome
cp examples/projects.toml examples/agents.toml ~/.config/agenthome/   # majd szerkeszd
```

## Használat

```
agenthome                       # TUI
agenthome add shop/backend --type dev [--name x] [--prompt "..."]   # új agent a repóhoz
agenthome rm shop/backend/dev           # agent törlése (leállítja)
agenthome list                          # projektek, repók, agentek állapottal, hibákkal
agenthome start shop/backend/dev        # indítás tmuxban
agenthome start shop/backend/dev --dry-run   # csak kiírja a claude parancsot
agenthome spawn shop/backend/dev        # új példány: shop/backend/dev~2, ~3, …
agenthome stop shop/backend/dev~2       # a többi parancs is elfogad példányt (~N)
agenthome attach shop/backend/dev
agenthome edit shop/backend/dev         # editor az agent mappájában
agenthome --config <projects.toml> ...  # másik konfig
```

TUI billentyűk: `j`/`k` vagy nyilak mozgás, `h`/`l` (←/→) csuk/nyit, `Enter` projekten
vagy repón csuk/nyit, agenten csatlakozik (ha nem fut, előbb elindítja), `s` indít, `x` leállít (y/n), `n` új példány a kijelölt agentből, `r` újraindít
(konfig újraolvasással), `e` editor, `a` új agent a repóhoz, `d` agent törlése (y/n), `E` agents.toml szerkesztése, `R` konfig újratöltés, `q` kilép.
Kilépéskor az agentek tovább futnak; a TUI újraindításkor megtalálja őket.

Csatlakozás:
- **tmuxon belül:** az agent a TUI melletti jobb oldali panelben nyílik meg (beágyazott tmux kliens),
  a fókusz átkerül oda. Másik agenten `Enter` ugyanabban a panelben vált; nyitott panelnél a
  `j`/`k` mozgás automatikusan követi a kijelölt futó agentet (a fókusz a TUI-ban marad).
  Fókuszváltás: `prefix ←/→`. Az agent leállításakor a panel bezáródik.
- **tmuxon kívül:** a TUI felfüggeszti magát, és `prefix d` (leválás) után visszatér.

## Mit kap az agent indításkor

| Mit | Hogyan |
|---|---|
| Role | `--append-system-prompt "<role>"` |
| MCP | generált `mcp.json` → `--mcp-config=<fájl>` (+ `--strict-mcp-config`, ha `strict_mcp = true`, ez az alap) |
| Skillek | generált plugin mappa, `skills/` alatt symlinkekkel → `--plugin-dir <mappa>` |
| Munkamappa | `tmux new-session -c <workdir>` |
| Egyéb | `--model`, `--permission-mode`, `-n <név>`, `extra_args` |
| Állapotjelzés | generált `settings.json` hookokkal → `--settings <fájl>` |

## Példányok

Egy agentből több példány is futhat (`n` a TUI-ban, vagy `agenthome spawn`). A példányok
azonos role/MCP/skill beállítással, saját tmux sessionben (`…-dev~2`) és saját állapotfájllal
futnak; a fában az agent alatt látszanak, és ugyanúgy csatlakozhatsz hozzájuk, leállíthatod
vagy újraindíthatod őket. A konfig nem változik; a példányokat a futó tmux sessionökből olvassa.

## Állapotjelzés

Indításkor az agent a saját hookjai mellé kap néhány AgentHome hookot (`SessionStart`,
`UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`). Ezek a rejtett
`agenthome hook <fájl>` parancsot hívják, ami a `status` fájlba írja az állapotot:

| Jel | Állapot | Mikor |
|---|---|---|
| `!` | vár rád | engedélykérés, `AskUserQuestion` |
| `●` | dolgozik | prompt elküldve, eszközhasználat |
| `✓` | kész | a válasz befejeződött (`Stop`) |
| `○` zöld | tétlen | elindult, még nem kapott promptot |
| `○` szürke | áll | nincs tmux session |

Projekt- és repósoron a gyerekek közül a legfontosabb állapot látszik (vár rád > dolgozik > kész).
Esc-es megszakítás után nincs `Stop` esemény, így a „dolgozik” a következő promptig megmarad.

A generált fájlok helye: `~/.local/state/agenthome/<projekt>/<repo>/<agent>/` (`$XDG_STATE_HOME`), minden
indításkor újragenerálva. A skill plugin neve `agenthome-<agent>`, így a skillek
`agenthome-<agent>:<skill>` néven jelennek meg a Claude Code-ban.

## Fejlesztés

```sh
cargo test
cargo clippy
```

Modulok: `config.rs` (konfig + ellenőrzés), `launch.rs` (fájlgenerálás, claude parancs,
start/stop), `tmux.rs`, `editor.rs`, `app.rs` (állapot, billentyűk), `ui.rs` (kirajzolás).
