# Phone access to a den workspace - research note

Status: research, no build decision. Written 2026-12-17. Tracked in issue #34.

The question: from a phone, see what a workspace is doing without first building
a VPN into the network den runs on.

## What den does today

dend serves a private unix socket next to the socket of the machine that draws
the windows. Nothing den runs is reachable from another machine, and nothing is
reachable over a network at all: a client reaches den by sshing in and running
the CLI there. That is the property the whole trust model rests on, so anything
added here has to be opt-in and has to stay read-only by default.

## Options

| option | code | reaches a phone on mobile data | risk |
| --- | --- | --- | --- |
| ssh app plus `den capture`, `zmx attach`, ntfy for the notifications | none | only if the machine is reachable | none for den |
| `den serve`: read-only HTTP (list, capture, events) on an overlay address, device tokens, PWA | medium | yes, through the overlay | a new listener in dend |
| a den-built tunnel, relay or rendezvous | large | yes | den becomes infrastructure someone must secure |
| an external overlay, optionally plus `den serve` | none, or medium | yes | someone runs one more host |

Decision: measure the first row for a week before writing any listener. The
third row is rejected: it conflicts with "invents no crypto, opens no ports" and
duplicates a solved problem on phones.

## Headscale, checked 2026-12-17

Headscale (github.com/juanfont/headscale) is a self-hosted implementation of the
Tailscale control server: BSD-3, one Go binary, sqlite by default.

- It is a control plane only. The data plane is the machines running the
  official Tailscale clients (WireGuard), with DERP relays for symmetric NAT.
- The official mobile apps accept a custom coordination server, so a phone joins
  without an app of ours. iOS: account icon, Log in, options menu, "Use custom
  coordination server". A running Headscale serves the instructions itself at
  `/apple` and `/android`.
- Not implemented: Taildrop, Funnel, Tailscale SSH. Implemented: MagicDNS,
  subnet routes, exit nodes.
- Costs: one more host to run, it listens on 443, and it is a single point of
  failure for new enrolments. Established tunnels usually survive an outage, key
  refreshes do not.

What this means for den: nothing in the code changes. `den host add panda@server`
where `server` is a MagicDNS name works as it does today, because den only needs
"an address that reaches that machine". The overlay earns its keep for the
machine that is not reachable over ssh - typically the laptop behind CGNAT that
draws the windows. A machine with a public ssh endpoint needs no overlay at all.

## Rules if a listener ever exists

- Bind a named interface, never `0.0.0.0`, and refuse to start on anything else.
- Read-only endpoints first: list, capture of one session, the event stream.
- Transport identity is the overlay's; authorization is den's (a device token
  from `den serve --pair`, scoped per workspace or host, revocable).
- A phone is a viewer, never a second drawing screen. Typing into a session needs
  an explicit flag and a takeover, so the desktop stops typing first.
- No overlay-specific API. Netbird, Nebula or plain ssh through a WireGuard hub
  must work the same way.

## Open questions

- What a viewer shows when the daemon is unreachable: stale state is worse than
  none, so it needs a timestamp and an explicit "unreachable" state.
- Whether a token may name one workspace or all of them.
- Which parts of the phone keyboard and scrollback a captured screen cannot
  replace, and whether that settles the go/no-go on its own.

## Non-goals

den runs no control plane, no relay, no rendezvous and no TLS termination for
this. If a user has no overlay, den says so in one line and names the three that
work, instead of shipping a fourth.
