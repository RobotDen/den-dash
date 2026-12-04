# Pushing data in

Any program that can send an HTTP request can feed a capability: a status script on a lab machine, a home-automation
rule, a CI pipeline. It sends the data as JSON in the capability's shape ([capabilities](capabilities.md)), and cards
show it like any other provider's. Nothing runs inside Den Dash; the built-in `push` pack's **Pushed data (webhook)**
connector just receives.

## Binding

On `/settings`, choose **Pushed data (webhook)** for a capability (status lists, for a command center) and set a
**push secret**: at least 32 characters, random, for example from `openssl rand -hex 32`. Like every secret it is
stored and never shown again, so keep your copy where the pushing program can read it. Changing the secret drops the
data pushed so far.

## Pushing

```sh
curl -fsS -X POST https://den.example/api/v0/push/lab-status \
  -H "Authorization: Bearer $DEN_PUSH_SECRET" \
  -H "Content-Type: application/json" \
  --data-binary @status.json
```

`lab-status` is the binding's id. The answer is `204 No Content` when the data was kept.

To keep the secret off the wire, sign instead of sending it. Compute an HMAC-SHA256 with the secret as the key, over
the Unix time in seconds, a dot and the exact bytes of the body, and send the time and the signature:

```sh
ts=$(date +%s)
sig=$({ printf '%s.' "$ts"; cat status.json; } | openssl dgst -sha256 -hmac "$DEN_PUSH_SECRET" -r | cut -d' ' -f1)
curl -fsS -X POST https://den.example/api/v0/push/lab-status \
  -H "X-Den-Timestamp: $ts" -H "X-Den-Signature: sha256=$sig" \
  -H "Content-Type: application/json" --data-binary @status.json
```

A signature is accepted for 5 minutes either side of the server's clock, so a captured request can't be replayed
later.

| Answer | Why |
|---|---|
| `204` | Kept. Cards show it on their next refresh. |
| `401` | Not authorized: a wrong or missing secret or signature, a stale timestamp, or a binding that doesn't exist or isn't a push binding. All look the same. |
| `400` / `415` | The body isn't JSON, or isn't sent as `application/json`. |
| `413` | Larger than 1 MiB. |
| `422` | Not the capability's shape; the answer says what is wrong. Nothing is kept. |

## What to know

- **Each push replaces the last.** Send the whole list each time, not changes.
- **Pushed data is held in memory.** After a restart, cards say there is no data yet until the next push, so push on
  a schedule (every minute, say), not only when something changes.
- **A signed-in admin's session doesn't count.** Only the push secret does, so a browser can't be tricked into
  writing data.
- Pushing carries data only. Cards on a pushed binding can't take actions.
