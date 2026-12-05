# The JSON API: who may read it

Everything under `/api/v0/` answers only a caller Den Dash knows:

- **the signed-in admin**, with the session from `/admin` ([getting an admin code](install.md#getting-an-admin-code));
- **an agent or robot**, with the token an admin issued on **Settings → Intents → Agents and robots**, sent as
  `Authorization: Bearer dd_agent_...` ([agents](mcp.md));
- **a paired screen**, with the device cookie it got when it was paired ([pairing](displays.md#pairing-a-screen)).

Anyone else gets `401` and no data, and the same answer whether what they asked for exists or not. A request that
sends an agent token that is unknown or revoked is refused, whatever else it carries.

| Route | The admin | An agent | A paired screen |
|---|---|---|---|
| `GET /api/v0/people` | everyone | itself and the person it acts for | the people whose role its display's audience sees |
| `GET /api/v0/places` | all | all (rooms, with nobody in them) | its display's place |
| `GET /api/v0/displays` | all | none | its own display |
| `GET /api/v0/displays/<display>`, `.../scenes/<scene>`, `.../rules` | any display | refused (`401`) | its own display only |
| `GET /api/v0/packs`, `/capabilities`, `/intents` | yes | yes | yes |
| `GET /api/v0/bindings`, `/ledger` | yes | refused (`403`) | refused (`403`) |
| `POST /api/v0/intents` | yes, from a page of this install | refused (`403`): agents act through `/mcp` | refused (`403`) |
| `POST /api/v0/displays/<display>/intents`, `/unlock`, `/lock`, `/assistant` | not a screen | refused | its own display only |

Some routes answer in their own way, outside this table:

- `/mcp` answers agent tokens only ([agents](mcp.md)).
- `POST /api/v0/push/<binding>` answers only a request signed with that binding's secret ([push](push.md)).
- A picture under `/media/` goes only to the admin and to paired screens whose audience may see its binding; anyone
  else gets the same `404` as for a picture that doesn't exist.
- `/healthz` and `/readyz` answer anyone, and say only `ok` or `ready`.

What a screen sees of a card's data is held to its display's audience (D37) as before; this page is about who may
ask at all.
