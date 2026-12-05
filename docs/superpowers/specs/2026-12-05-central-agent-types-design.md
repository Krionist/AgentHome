# Központi agent-típusok

## Cél
Az agentek ne repónként (`<repo>/.agenthome/agents.toml`) legyenek rögzítve. Egy központi
`agents.toml` csak **típusokat** definiál; az agenteket a TUI-ban (vagy CLI-ből) hozzuk létre
egy típus kiválasztásával egy repóhoz.

## Konfig
```
~/.config/agenthome/
  agents.toml      # [[type]], közös [mcp.*] és [skills]
  projects.toml    # [settings], [[project]]  (változatlan)
  <projekt>.toml   # [[repo]] lista           (változatlan)
~/.local/state/agenthome/agents.json   # TUI/CLI által kezelt agentek
```

### agents.toml
- `[[type]]` mezői: `name`, `role` / `role_file`, `mcp`, `skills`, `model`, `permission_mode`,
  `extra_args`, `strict_mcp`, `editor`. Nincs `workdir` (a repó útvonala a munkamappa).
- `role_file` és a skillek útvonala az `agents.toml` mappájához képest értendő.
- Az `[mcp.*]` és `[skills]` szekciók ide költöznek a `projects.toml`-ból; a repó-szintű
  felülírás megszűnik.
- A repókból eltűnik a `.agenthome/`; a repó-szintű `agents.toml` betöltése törlődik.

### agents.json
- Bejegyzés: `{ name, type, project, repo }`. Azonosító: `projekt/repo/név`; a példányok
  (`~2`, `~3`) a régi módon működnek, a futó tmux sessionökből olvasva.
- Ha egy bejegyzés típusa nem létezik az `agents.toml`-ban: hiba a `list`-ben és a TUI-ban,
  a bejegyzés nem törlődik.
- Az `agents.toml`-t a program sosem írja; az `agents.json`-t csak a program.

## TUI
- Repón `a`: popup, típuslista kiválasztása, majd név (alapértelmezés: a típus neve),
  Enter = létrehozás. Egyező név ugyanazon a repón: hiba.
- Agenten `d`: törlés az `agents.json`-ból (y/n; ha fut, előbb leállítja).
- `E`: `agents.toml` megnyitása a meglévő editor-logikával.
- A többi billentyű változatlan.

## CLI
- `agenthome add <projekt>/<repo> --type <típus> [--name <név>]`
- `agenthome rm <projekt>/<repo>/<név>`
- `start|stop|spawn|attach|edit|list` változatlan.

## Kód
- `config.rs`: repó-szintű betöltés törlése; `agents.toml` (típusok, mcp, skills) és
  `agents.json` betöltése; agent = típus + repó összeállítása.
- `launch.rs`: a `workdir` a repó útvonala, a role/mcp/skill a típusból.
- `app.rs` / `ui.rs`: létrehozó popup, `a` / `d` / `E` billentyűk.
- `main.rs`: `add` és `rm` parancsok.
- `examples/`: `agents.toml` típusokra átírva; `.agenthome/` törlése a repóból; README frissítése.

## Tesztelés
- Egység: `agents.toml` parse (típusok, hiányzó `role`), `agents.json` oda-vissza,
  ismeretlen típus hibaként jelenik meg.
- Egy dry-run ellenőrzés: `add` után `start <id> --dry-run` a típus role/mcp/skill értékeivel
  és a repó útvonalával építi a parancsot.

## Kihagyva (YAGNI)
Típusok szerkesztése a TUI-ból, típus-öröklés, repónkénti felülírás, migrációs eszköz.
