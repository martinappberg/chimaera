# Telemetry: the active-install count

The Chimaera desktop app sends one small, anonymous message a day so the maintainer can see how many people use Chimaera. This page says exactly what it sends, what it never sends, and how to turn it off.

## What is sent

At most once per UTC day, the app sends this JSON body to `https://ping.chimaera.sh/v1/active`:

```json
{"v":"0.81.2","os":"macos","arch":"aarch64","week":true,"month":false}
```

| Field | Meaning |
|---|---|
| `v` | The app's version. |
| `os` | The operating system: `macos`, `windows` or `linux`. |
| `arch` | The processor architecture: `aarch64`, `x86_64`, and so on. |
| `week` | `true` when this is the install's first successful ping this ISO week (Monday to Sunday, UTC). |
| `month` | `true` when this is the install's first successful ping this calendar month (UTC). |

That is the whole body. The request carries the fixed header `User-Agent: chimaera-app` and no cookies.

## Why no identifier is needed

The server only counts requests. Each install sends at most one ping a day, so the pings on a day are the day's active installs. The pings with `week` set are the week's active installs, and the pings with `month` set are the month's. No ping needs to be told apart from another, so none carries anything that could tell them apart.

## What is never sent

- No install ID, device ID, account ID, or hash of any of them.
- No hostname, username, file path, workspace or project name.
- No locale, time zone, or screen size.
- Nothing about your agents, sessions, files, or what you do in the app.

The endpoint does not read or store your IP address or the request headers. Its code is in [infra/active-ping](infra/active-ping/README.md).

## When it is sent

- Only from the desktop app. The daemon never sends anything, on any host: not on your computer, not on a remote server, not on a cluster login node or in a Slurm job. `chimaera serve` in a browser never sends it either.
- Only from a release build. A development build never sends it.
- Not before you have seen the notice. On first launch, Home shows a card, "Chimaera counts active installs". Nothing is sent until you answer it with OK or Turn off.
- About 30 seconds after the app starts, and then every 6 hours with the app's update check, so an app that stays open for days still counts on each day. A failed send is not retried in a loop; the next attempt is the next launch or the next check.

## How to turn it off

Any one of these turns it off:

- **Settings.** Open Settings → Updates and turn off **Count this install as active**. The notice's **Turn off** does the same.
- **`DO_NOT_TRACK=1`.** Any value except empty or `0` turns it off.
- **`CHIMAERA_TELEMETRY=0`.** Also `false`, `off` or `no`, in any case.

An environment variable wins over the setting. Settings then shows the switch off and says which variable turned it off.

The environment variables must be in the app's own environment. On macOS, an app opened from the Dock or Finder does not read your shell profile; use `launchctl setenv DO_NOT_TRACK 1` and restart the app, or use the Settings switch.

## How to see it

- **Settings → Updates** shows the exact JSON a ping from your install would send now, under the switch.
- **`CHIMAERA_TELEMETRY_DEBUG=1`** makes the app print the exact body to standard error instead of sending it (`chimaera telemetry (debug): would POST …`). It never sends in this mode. It also runs in a development build, so the flow can be tested; the notice, the setting and the environment opt-outs still apply.

## Where it is stored

The app keeps `telemetry.json` in its data folder (normally `~/.chimaera`): whether the count is on, whether the notice was answered, and the date of the last successful ping. Nothing else.

## Changes

Any change to what is sent will be announced in the release notes before the release that ships it. The app's tests pin the exact set of fields, so a new field cannot be added by accident.
