# SubwaySim 2 Multiplayer

The SubwaySim 2 multiplayer mod with its server, launcher and relay. Players run the launcher; a host runs the
dedicated server, which owns the world (clock, weather, AI traffic, signals) while each
game is only a client.

| Program | Runs on | Does |
|---|---|---|
| `mp-server` | a PC on the LAN, or a server anywhere (Linux x86_64 and arm64, Windows) | world clock, AI traffic, players |
| `mp-launcher` | each player's PC (Windows, [Linux with Proton](#players-on-linux)) | server list, checks the mod, relay, starts the game, which joins by itself |
| `mp-relay` | a player's PC, without the launcher | the game's UDP port <-> the server over WebSocket |
| `mp-sim` | anywhere | runs the AI traffic for hours without players and reports problems |
| `mp-compare` | anywhere | compares a recorded singleplayer game with the server's AI traffic |

Build: `cargo build --release` (Rust 1.82 or newer). The programs are in `target/release/`.
On Linux the launcher needs `pkg-config` and OpenSSL's headers (`libssl-dev`) to build.

## This repository

| Path | What |
|---|---|
| `mp-proto/`, `mp-server/`, `mp-relay/`, `mp-launcher/` | the Rust workspace |
| `mods/SWS2_Multiplayer/` | the [game mod](mods/SWS2_Multiplayer/README.md) players install (the client) |
| `mods/SWS2_MultiplayerServerExport/` | the [export mod](mods/SWS2_MultiplayerServerExport/README.md) that makes the server's data |
| `tests/` | end-to-end tests in Python: the mod's real Lua client against the Rust programs |
| `data/` | the maps' server data for local runs and tests; not in git (derived game content) |

The protocol is defined by the mod (`Lua/MP_Protocol.lua`, `Lua/MP_Config.lua`).
`cargo test` checks the Rust schemas against it, and the end-to-end tests run its Lua
client. (`MP_MOD_DIR` and `MP_EXPORT_DIR` point the tests at other copies of the mods.)

### Building the mods

The paks are built in the SubwaySim 2 modding kit, which looks for mods in its
`Plugins/SubwaySim_Extern` folder. Link them there (PowerShell), so the files stay in this
repository:

```
$kit = "C:\path\to\ModdingKit\Plugins\SubwaySim_Extern"
foreach ($mod in "SWS2_Multiplayer", "SWS2_MultiplayerServerExport") {
  New-Item -ItemType Junction -Path "$kit\$mod" -Target "$PWD\mods\$mod"
}
```

Then build a pak with `tools\BuildMod.bat`, or `tools\BuildMod.bat SWS2_MultiplayerServerExport`.
Set `MODDING_KIT` to the kit's folder first, or put `set "MODDING_KIT=C:\path\to\ModdingKit"`
into `tools\BuildMod.local.bat`. The pak ends up in the kit's `Output` folder. Use this script
rather than the kit's own build: that one puts 155 MB of the kit's shared assets into every pak.

### Releases

1. Set the mod's new version (mod.lua, MP_Config.lua, the .uplugin), write what is new into
   `changelog/<version>.en.md` and `.de.md`, and push the tag `v<version>`.
2. The release workflow builds the server (Windows, Linux x86_64 and arm64) and the launcher
   (`mp-launcher.exe`, `mp-launcher-linux-x86_64`) into a **draft** release, with the changelog as its
   description.
3. Build the pak (`tools\BuildMod.bat`), attach `SWS2_Multiplayer_v1.pak` to the draft and publish it.

Launchers offer the update once the release is published.

The workflow signs `mp-launcher.exe`, `mp-server.exe` and the Linux launcher (with `tools/sign.sh`,
into a `.sig` file next to it) and fails without the certificate: make it once with
`tools\NewSigningCert.ps1`, which also says how to give it to GitHub.

### Checking a download

The Windows programs of a release are signed with our own certificate. Windows doesn't trust it
and still says the publisher is unknown, but you can see whether a file is ours and unchanged
(PowerShell):

```
$s = Get-AuthenticodeSignature .\mp-launcher.exe; $s.Status; $s.SignerCertificate.Thumbprint
```

The fingerprint must be exactly `92EEFA3842DB55A84BBACCCA6EACA2BBFB13AAE8`, and the status must
not be `HashMismatch` (the file was changed) or `NotSigned`. `UnknownError` is normal: it means
Windows doesn't know the certificate. A signature under our name with another fingerprint is not ours.

The Linux launcher has the same certificate's signature in a file of its own,
`mp-launcher-linux-x86_64.sig`. With both files in one folder:

```
openssl smime -verify -noverify -binary -inform DER -in mp-launcher-linux-x86_64.sig \
  -content mp-launcher-linux-x86_64 -signer signer.pem -out /dev/null &&
  openssl x509 -in signer.pem -noout -fingerprint -sha1
```

It must say `Verification successful` and then the same fingerprint, here with colons
(`92:EE:FA:...`). The Linux server has no signature.

## The server's data

The server needs two files per map. Both are made in the game by the
**SWS2_MultiplayerServerExport** mod: install it, start a **Sandbox** game on the map, wait until it has loaded and press
**Ctrl+Shift+E**. The game writes to `Documents/My Games/SubwaySim 2/`:

- `MP_Map_<map>.lua`: the track network (segments, signals, stations, stop points).
- `MP_Data_<map>.lua`: stations, timetables, the day plans of a reference week (plus
  dated plans for maps that add trains by date, such as Hamburg), train compositions
  and interlockings.

Both hold JSON despite the extension (the game can only save `.lua` files). On the game
PC the server finds them there; on any other host (a Linux VPS) copy both into the data
folder (`--data-dir`, default `data`). The server then needs no game files, no Python and
no Lua. (`MP_Data_<map>.json`, the same file under another name, works too.)

Redo both after a game, DLC or mod update, and once for data exported before the train types
had names (the [Discord presence](#discord) leaves the type out without them). The server's log names the settings of a map it doesn't know
("unknown stop setting ..., used 12 times"): there its trains may differ from the game's until a newer server knows them.

Players install the mod's pak, `SWS2_Multiplayer_v1.pak` from the GitHub releases, in
`Documents/My Games/SubwaySim 2/Mods`; the launcher checks that it is there before it
starts the game. A repeated download, `SWS2_Multiplayer_v1 (1).pak`, which the game doesn't load,
gets its right name if there is no other pak of the mod. The pak is the only way the mod is distributed: servers don't hand it out.
For development, put the mod's `Lua` files into `Mods/SWS2_Multiplayer/` yourself: they
replace the pak's scripts.

## Running

```
mp-server --map Berlin --name "My server"
```

Options: `--config <file>`, `--port` (UDP for games on the LAN and TCP for launchers,
default 47820), `--ws-port` (only if TCP needs another port; 0 = off), `--bind`, `--name`, `--max-players`, `--date YYYY-MM-DD`,
`--time HH:MM`, `--timescale`, `--density 1..4`, `--weather <preset>`, `--no-traffic`, `--web-map`,
`--trusted-proxies <list>`, `--map-file`, `--data-file`.
Console commands: `say <text>`, `players`, `status`, `net` (messages and bytes per type since the last
`net`), `trains`, `time`,
`timescale <x>`, `weather <preset>`, `remove <train>` (takes a stuck train off the map; it comes back
for a later run), `takeback <train> [30m, 2h, 7d] [reason]`, `kick <player> [reason]`,
`ban <player or address> [30m, 2h, 7d] [reason]`, `unban <address or name>`, `bans`, `quit`.
Ctrl+C (or SIGTERM) stops it.

`takeback` takes a train from the player who drives it: the AI drives on, and the player stays on
the server, is told why if you give a reason, and can't take over a train for `strike_pause`
(10 minutes) or the time you name. The pause counts for the [player key](#player-key).

A player is named by the id (see `players`) or the name, in quotes if it has spaces.

A ban of a player counts for their [player key](#player-key) and their address (of IPv6 the /64 network),
so neither a new name nor a new address helps. It lasts 24 hours if you name no time, on this server only
and until it restarts. On your LAN, or behind a proxy the server
[doesn't know](#behind-a-reverse-proxy), an address says nothing about who it is: there the ban counts
for the key only. `ban <address>` keeps out everybody at that address.

#### Player key

The mod saves a random key on the player's PC (`Documents\My Games\SubwaySim 2\MP_Key.lua`) and sends it
to every server it joins. It tells a server that a player is the same one, also under another name; it is
no login, and a player who deletes the file gets a new one. Bans, and the pauses of `takeback` and
[strikes](#config-file), count for it. The log and `players` show a short tag of it (`#a1b2c3`). Mods older
than 0.9.35, which send no key, can't join.

### Config file

`mp-server.toml` in the folder the server starts from (or in its data folder, or
`--config <file>`) sets the server's **name**, the **map**, a **password**,
**max_players** and **repaints**. Start from [`mp-server.example.toml`](mp-server.example.toml).
`--name`, `--map` and `--max-players` on the command line override the file.

- **Password:** players enter it in the launcher next to Play (a 🔒 in the server list
  marks such servers); the plain relay takes `--password` or `MP_PASSWORD`. The password
  never goes over the wire: the server sends a random challenge and the client answers
  with an HMAC of it (`mp-proto/src/auth.rs`), before any game traffic.
  Five wrong passwords lock an address out for a minute (of IPv6 its whole /64 network).
  Over UDP only the game on the server's own PC joins without logging in; other PCs on the
  LAN use the launcher, which finds such a server by its address (it does not answer the
  LAN search).
- **Live map:** `web_map = true` (or `--web-map`), see below.
- **Mod version:** a game with another protocol version, or with a mod older than the
  server needs (`MIN_MOD_VERSION` in `mp-proto/src/version.rs`), can't join; the game's main
  menu says why. `min_mod_version = "0.9.1"` asks for a newer mod, for example after you
  handed out a new pak.
- **Map:** players need the same map as the one that was exported, a mod's or the game's own.
  The game sends a fingerprint of the map's timetables when it joins and of the track and
  signals once the map has loaded (`Lua/MP_MapCheck.lua`); the server compares them with its
  own data (`mp-server/src/mapcheck.rs`) and turns down who has another version, with the
  reason. Only the contents count: closed beta, public beta and release play together as long
  as their maps are the same. Other tracks in the same build of the game (a DLC, Hamburg's
  construction sites) and other signals only show up in the log. After an update that changes
  the map, export it again. `check_map = false` lets everybody in and only logs. A player who
  is turned away is told which of their mods changes the map, if the game can tell.
- **Mods:** see [Mods the players need](#mods-the-players-need).
- **Idle players:** a player who stands although the departure time is past and the signal
  is clear gets a warning, and a minute later the AI drives the train in that player's game,
  until they take control again. At the end of the service, or if they don't answer the summary, the
  server gets the train back. `idle_takeover = 180` sets the seconds, 0 switches it off.
  Creeping counts as standing. Changing ends doesn't: the walk to the other cab is free, and
  there the time starts anew. If the train still doesn't get on, the server takes it back
  (`idle_take_back = 90` seconds, 0: never).
- **Wrong ways:** a player's train can't be driven into another one and moves back 50 m at
  most, whatever its game reports (`keep_apart = false` allows it). Who drives where the
  train has no way is warned, and loses the train if they aren't back in time
  (`wrong_way_take_back = 60` seconds, 0: never).
- **Slow driving:** a player who loses five minutes by driving slowly (a warning after three) loses the
  train (`slow_take_back = 300` seconds, 0: never). It only counts while the train is late and
  the signals are clear; driving at a normal speed makes up for it.
- **Jams:** a train of the server that hasn't got on for 10 minutes with no other train in its way is
  taken off the map, so that those behind it can go on; one behind others after 20 minutes. It
  comes back for its next run that it can start on time.
- **Strikes:** whoever holds up the others with an idle, slow or stray train three times within half
  an hour waits 10 minutes for the next train. `strikes = 3` and `strike_pause = 10` change
  that, 0 switches it off.
- **Reckless driving:** three offences within half an hour and the player is removed, and can't
  join again for 10 minutes; the AI drives their train on. Before that, a message in the game says what was
  wrong and how many offences it makes. An offence is:
  - speeding: 15 seconds at more than 10 km/h over the limit (a warning after 8), and every 15 seconds more;
  - passing a red signal, each time the game puts the train back before it;
  - driving from the cab at the rear, in reverse: after 100 m (a warning after 30), and every 200 m more.

  The AI in a player's game is never judged. `driving_offences = 3`, `speed_tolerance = 10` (km/h) and
  `kick_pause = 10` (minutes) change it; `driving_offences = 0` switches it off, `speed_tolerance = 0` only the
  speeding. The removal counts as a ban for that time: `bans` shows it, `unban` lifts it. The cab and the red signals are
  known from what the player's game says, so a changed mod could hide them.
- **Night service before weekdays:** the game runs trains through the night only at weekends,
  so a server that runs all the time is empty for some hours on weekdays. `night_service =
  ["U1", "U2"]` (or `true` for all lines) fills those nights: the lines run the trips of the
  coming Saturday that fit between the weekday's last trains and its first ones, with their
  departure boards and waiting passengers. Off by default, as singleplayer has nothing like it.
  Only lines that run on Saturday nights can (in Berlin not the U4). Empty trains that the
  weekday leaves waiting on a line for hours are left out on those nights, they would hold up
  the night trains. Players need mod 0.9.36 or newer.
- **Absent players:** who touches no key, mouse or controller for 20 minutes is removed;
  two minutes before, a message in the game asks whether they are there. They can join again.
  `afk_kick = 20` sets the minutes, 0 switches it off. Riding along or watching the AI drive
  is fine as long as you look around now and then.
- **Limits:** `max_players_per_address = 4` players from one address on the internet (0: any
  number). Joining and take-overs are limited per player (joining over UDP for all together), and a
  connection that floods the server is closed; those protect the server and are fixed.
- **Repaints:** in SubwaySim 2 a repaint is a train composition of its own (a repaint
  mod's `trainComposition`). For a composition the timetables ask for, the config lists
  the compositions the server spawns instead, with weights:

  ```toml
  [repaints."mods.UBahnSimBerlin_Gesamt.USB_H97_01_1x"]
  "mods.UBahnSimBerlin_Gesamt.USB_H97_01_1x" = 3   # the original, 75 %
  "mods.MyRepaintMod.USB_H97_01_1x_SR" = 1          # the repaint, 25 %
  ```

  Each train gets one when it is planned. Players without the repaint's mod see the
  original (the server sends both). The server warns at start about repaints that are not
  in its game data (export the map with the repaint mods installed, so it knows their
  length) and about repaints of another length.

### Mods the players need

A server can make sure that its players have the same version of its mods, so that a train
has the same length, doors and cab for everybody:

1. Install the mods on your game PC, export the map (see above) and run `mp-launcher mods`.
   It writes `MP_Mods.toml` with the SHA-256 of each pak in the game's `Mods` folder, next to
   the map's exports.
2. Copy `MP_Mods.toml` into the server's data folder, together with the exports.

The server finds out by itself which of these mods it needs: the map's, those of the trains
in its timetables and those of the repaints. Its log names them at the start. The launcher
compares them with the player's before it starts the game, and the server turns down who has
none or another version. After an update of a mod do both steps again.

- `required_mods = ["Name"]` in the config file asks for more mods.
- `optional_mods = ["Name"]`: players may do without this mod and see the original trains
  instead, but not have another version of it. Only for mods of repaints.
- To accept an older version as well, add its checksum to the list in `MP_Mods.toml`:
  `sha256 = ["new", "old"]`.
- A mod that isn't in `MP_Mods.toml` is not checked, so without the file everything is as before.
- Players need a launcher that knows the check (older ones are told so when they join), or
  `mp-relay --mods-dir <Mods folder>`. A game on the server's own PC that joins without
  either is not checked.
- It is there against mix-ups, not against cheating: a changed launcher can claim anything.

A server with mods on one of the game's own maps needs a data folder of its own (`--data-dir`):
its exports have the same names as those without the mods.

### Live map

With `web_map = true` the server shows its traffic in the browser, at
`http://<server>:47820/` (the WebSocket port, nothing else to open): tracks, signals,
trains with their delay, course and car numbers and what holds them up, and which player
drives what. It is off
by default, because it shows the players' names and trains and sends the track layout
(derived game content) to every visitor. A server with a password asks for it. Over plain `http` the page and the traffic are not encrypted (the password
itself is never sent); for `https`, use the same [reverse proxy](#behind-a-reverse-proxy) as for `wss://`.

### Players on the same LAN

Each player runs **`mp-launcher`**: servers on the LAN show up in the list on their own.
A server with a password doesn't answer the LAN search: add it by its address.

The launcher's window is in German on a German Windows or Linux and in English otherwise.

### Players on Linux

There is a launcher for x86_64 Linux, for the game run by Steam with Proton. Start the game once
from Steam first, then:

```
chmod +x mp-launcher-linux-x86_64
./mp-launcher-linux-x86_64
```

It finds the game's folder in the Proton prefix (`steamapps/compatdata/2707070`, also in another
Steam library and with the Flatpak or Snap Steam). The mod's pak belongs into
`pfx/drive_c/users/steamuser/Documents/My Games/SubwaySim 2/Mods` there; the launcher's **Update**
puts it in. If the launcher doesn't find the game, set `MP_GAME_DIR` to that `SubwaySim 2` folder.
**Play** starts the game through Steam. The [Discord status](#discord) also works with the Flatpak and
Snap Discord.

It needs glibc 2.35 and OpenSSL 3 (Ubuntu 22.04, Debian 12 or newer). **Not tried:** a game under Proton.

### Updates

At its start the launcher asks GitHub for the latest release. If that has a newer launcher or another
pak than the one installed, it offers **Update**: the pak goes into the `Mods` folder (with the game
closed), a new launcher replaces itself and starts again. A download that doesn't have the checksum
GitHub gives for it is thrown away, and so is a launcher that is neither signed
by us ([Checking a download](#checking-a-download)) nor, on Windows, with a certificate Windows
trusts. `mp-launcher update` does the same without the window
(`--check` only says what there is). A launcher built by yourself updates the pak, never itself.

### Discord

While the launcher is open, your Discord profile shows what you do (Discord's desktop app
on the same PC; no login):

| You | Discord shows |
|---|---|
| have the launcher open | In the launcher |
| clicked Play | the server, "Joining" |
| drive | line, destination and, when late, the delay |
| walk | "On foot", at a station with its name |
| ride a train | "Riding along" |

On a server, the second line is always its name and player count ("Berlin #1 · 3/16"; the map
for a server without a name of its own), with the time since you joined. A small picture in the
logo's corner shows driving, walking or riding. Hover it while driving for train type and
course; hover the logo for the map and, while driving, the next stop.

The texts are German on a German Windows and English otherwise. It never shows a server's address; the name is shown also for a server with a password.
Untick **Show on Discord** (**Auf Discord anzeigen**) at the bottom of the launcher to turn it off. What you drive,
walk or ride needs a server that is new enough; the launcher asks it with your [player key](#player-key),
so it tells nobody else what you do.

### Players over the internet
Open TCP port 47820 on the server (firewall). Each player runs **`mp-launcher`**, adds the
server's address (`my-server.example.org`, `host:port` or `host/path`; the address of
a live map works too) and clicks Play. The launcher checks that the mod is installed, starts its relay and the game; the game
joins from its main menu by itself.

Players need no `ws://` or `wss://` in front: the launcher tries `wss://` on port 443 and `ws://` on ports 47820 and 80 at once
(or both on the port you name), and prefers the encrypted one. Whoever writes `ws://` or `wss://`
(or `http://`, `https://`) in front gets only that one, and is told if the other would work.

Without the launcher (for development), run the plain relay and press Ctrl+Shift+J in the
game's main menu. The mod only reacts to that key in developer mode: create
`Documents\My Games\SubwaySim 2\MP_Dev.lua` containing `return { debugKeys = true };`.

```
mp-relay --server ws://my-server.example.org:47820 [--password <password>]
```

The relay holds UDP port 47820 on the player's PC, so the game finds it. The game can only search
with a broadcast, which a VPN or an inactive network adapter may swallow. On Windows and Linux the launcher then finds
the game itself and has its relay call it over 127.0.0.1; the plain relay only waits for the broadcast. The players need
no open ports. For TLS (`wss://`), put the server [behind a reverse proxy](#behind-a-reverse-proxy).

A server and a relay on the same PC both need UDP 47820: start that server with another
`--port`, for example 47821, and the relay with `--server ws://127.0.0.1:47821`.

## Linux VPS

Each release has the server for x86_64 and for arm64
(`sws2-multiplayer-server-<version>-linux-<arch>.tar.gz`, glibc 2.35 or newer: Ubuntu 22.04, Debian 12).
Copy `mp-server` (from there, built on Linux yourself, or with the Dockerfile), the data folder and your
`mp-server.toml` (put it into the data folder), for example to `/opt/mp-server/`. As a systemd service, `/etc/systemd/system/mp-server.service`:

```
[Unit]
Description=SWS2_Multiplayer server
After=network-online.target

[Service]
WorkingDirectory=/opt/mp-server
ExecStart=/opt/mp-server/mp-server --data-dir /opt/mp-server/data
Restart=on-failure
DynamicUser=yes

[Install]
WantedBy=multi-user.target
```

`systemctl enable --now mp-server`; the log is in `journalctl -u mp-server -f`. Without a
terminal the console commands are off.

With Docker (build in the repository root):

```
docker build -t mp-server .
docker run -d --name mp-server -p 47820:47820/tcp \
  -v /opt/mp-server/data:/data mp-server --map Berlin --name "My server"
```

Players need only the TCP port. UDP is for games on the server's own LAN: don't open it to the internet.

## Behind a reverse proxy

Caddy or nginx in front of the server gives it TLS, and several servers one domain:
`wss://my-server.example.org/berlin-1` in the launcher, `https://my-server.example.org/berlin-1`
for the live map. The proxy passes on only TCP; the game's UDP port stays on the LAN.

The server sees only the proxy's address. Name it in `trusted_proxies`, and the server takes each
player's address from `X-Forwarded-For`:

```toml
trusted_proxies = ["127.0.0.1"]    # addresses or networks; or --trusted-proxies 127.0.0.1
```

Without it, all players count as one: five wrong passwords lock everybody out for a minute, the
limits per address are off, and no player can be banned by name. The log says so when it sees
such a proxy, with the address to enter. To check it, join and type `players` in the console: it shows
`<your address> via <proxy>`.

**Name only your proxies.** Whoever connects from one of these addresses can claim any other.
So the players must not reach the server's own port: close 47820 in the firewall, or start the
server with `--bind 127.0.0.1` if the proxy runs on the same machine.

### Caddy

Several servers by path, on ports of their own (`--port`). Caddy gets the certificate by itself
and sets `X-Forwarded-For`.

```
(mp) {
	@{args[0]} path /{args[0]} /{args[0]}/*
	handle @{args[0]} {
		uri strip_prefix /{args[0]}
		reverse_proxy {args[1]} {
			stream_close_delay 24h
		}
	}
}

my-server.example.org {
	import mp berlin-1 127.0.0.1:47820
	import mp berlin-2 127.0.0.1:47821
	respond 404
}
```

For a single server without a path, `reverse_proxy 127.0.0.1:47820 { ... }` alone is enough. Without
`stream_close_delay`, every reload of Caddy's config throws the players out.

Without TLS, write `http://my-server.example.org` instead of `my-server.example.org` in the Caddyfile.

### nginx

```nginx
server {
    listen 443 ssl;
    listen [::]:443 ssl;
    server_name my-server.example.org;
    ssl_certificate     /etc/letsencrypt/live/my-server.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/my-server.example.org/privkey.pem;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;

    location / { return 404; }
    location ~ ^/berlin-1(/|$) {
        rewrite ^/berlin-1/?(.*)$ /$1 break;
        proxy_pass http://127.0.0.1:47820;
    }
    location ~ ^/berlin-2(/|$) {
        rewrite ^/berlin-2/?(.*)$ /$1 break;
        proxy_pass http://127.0.0.1:47821;
    }
}
```

- **Don't leave out the `X-Forwarded-For` line:** nginx would pass on what the client wrote there, and anybody could
  pretend to be somebody else.
- A `proxy_set_header` inside a `location` switches off all those of the `server` block for it.
- Redirects from `http` to `https`, or from `/berlin-1` to `/berlin-1/`, are fine: launcher and relay follow them on the same
  host name, but never from `https` to `http`. For another host name they only show the new address. Older launchers follow none.
- nginx's time limits can stay as they are: the server pings every connection every 20 seconds.

### Proxy in another Docker container

Give the proxy a fixed address and trust only that one, not the whole network: Docker's gateway is in it, and
some connections from outside seem to come from there. The game servers publish no ports.

```yaml
services:
  caddy:
    image: caddy:2
    ports: ["80:80", "443:443"]
    volumes: ["./Caddyfile:/etc/caddy/Caddyfile:ro", "caddy_data:/data"]
    networks: { mp: { ipv4_address: 172.30.0.2 } }
  berlin-1:
    image: mp-server
    command: ["--map", "Berlin", "--name", "Berlin #1", "--web-map", "--trusted-proxies", "172.30.0.2"]
    volumes: ["./data:/data:ro"]
    networks: [mp]
networks:
  mp: { ipam: { config: [{ subnet: 172.30.0.0/24, ip_range: 172.30.0.128/25 }] } }
volumes: { caddy_data: {} }
```

In the Caddyfile the server is then `berlin-1:47820`. If only the server is in a container and the proxy on
the host, publish the port as `127.0.0.1:47820:47820/tcp`, and trust the address the server's log names.
If `players` shows a `172.` address for players from the internet, Docker hides their address from the proxy
(often with IPv6, when the Docker network has none).

### What has been tried

With Caddy 2.11.9 and nginx 1.30.9 on Windows, on local ports with a self-signed certificate: paths, the live map,
`X-Forwarded-For`, a minute of silence, and the launcher's messages for errors. **Not tried:** the
launcher over `wss://` with a real certificate, Caddy's automatic certificates, the Docker example, and
a game played through either.

## Checks

CI runs `cargo test` on Windows and Linux, the mod's Lua tests, and the map check, map export and recorder tests.
It has no map files and builds with `--cfg no_map_data`, which shows the tests that need them as ignored
(a new one gets `#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]`, or CI fails). So run
`cargo test` with the maps before a release. The files are derived game content and stay out of git: put `MP_Map_<map>.lua` and
`MP_Data_<map>.lua` (or `.json`) into `data/`, or keep them in `My Games`; the newest file
counts.

- `cargo test` (`--release`: the traffic tests run much faster): wire format, schemas
  against the mod's `Lua/MP_Protocol.lua`, config, dates, game data, signal speeds, the
  door and vehicle relay, a map export, and on the real data (skipped without) a
  player's take-over and 40 minutes of traffic per map.
- `mp-sim --data-dir data --date 2026-12-16 --from 7:00 --hours 1`: the AI
  traffic for an hour; reports overspeed, overlapping trains and problems.
- `mp-sim --check-signals --map Hamburg --data-dir data`: drives every different run of the
  map's timetables alone over the empty map, also over the alternative platforms, and lists
  each signal that would stay at stop for a driver. Use it with every new map or map export
  (about 10 s with `--release`; `cargo test` runs it on all maps in `data/`).
- `mp-compare --data-dir data`: is the server's traffic that of the game? Compares the newest
  recording of a singleplayer game (made with the
  [export mod](mods/SWS2_MultiplayerServerExport/README.md), Ctrl+Shift+R) with the server's
  traffic of the same hours: which trips run, platforms, stopping places, times at and between
  stops, signals, aspects, speed limits and speeds. The server's traffic runs five times with
  other random numbers, and only what none of them does counts; "by chance" is how much one
  more run differs from them. `-v` lists every case. `--with <other recording>` compares two
  games instead.
- `mp-trains --map Berlin`: how many trains there are for players in every hour of a day. More
  players than that can join, but not all of them can drive.
- `python tests/loadtest.py [--map Berlin] [--players 16,32,48] [--parallel]` (Python with `pip
  install lupa psutil`, after `cargo build --release`): what that many players cost a server.
  Starts its own server on this PC and fake players (`mp-load`).
- `python tests/clientcost.py` (lupa): what the mod's Lua costs a game per message, train and avatar.
- `python tests/test_server.py [-v] [--release]` (Python with `pip install lupa`, after
  `cargo build`; needs Berlin's data): the mod's Lua client against `mp-server`, directly
  and through `mp-relay`, and `mp-launcher` without its window. `CARGO_TARGET_DIR` points
  it at a build elsewhere (e.g. while a running program locks `target/`).
- `python tests/test_livemap.py [-v] [--release]` (as above): the live map's page, login and
  answers.
- `python tests/test_mapcheck.py [-v] [--release]` (as `test_server.py`, but without game data):
  players with the server's map mod, another version of it and none.
- `python tests/test_mapexport.py` (lupa): the export mod's real scripts on a fake
  network; the Rust server loads the result.
- `python tests/test_recorder.py` (lupa): the export mod's recorder in a fake game; the Rust
  side reads the files.

The mod's own Lua tests (puppets, doors, vehicle state, signals, menus) are in
`mods/SWS2_Multiplayer/tests/`.

## License

Copyright (C) 2026 the SubwaySim2-MP contributors.

The mods in `mods/` are licensed under the GNU General Public License v3.0 or later (see the `LICENSE` in each folder). Everything else is licensed under the [GNU Affero General Public License v3.0](LICENSE) or later. You may use, change and share it; if you distribute a changed version, or run a changed server that others connect to, you must publish its source under the same license. SubwaySim 2 and its content belong to their owners and are not covered by this license; the map data the export mod writes is derived game content and is not part of this repository.
