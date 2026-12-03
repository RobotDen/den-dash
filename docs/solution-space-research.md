# Solution-space research (milestone 0)

Before writing any code for Den Dash we looked at what already exists in five areas the project overlaps with, to
learn from it, to avoid its known mistakes, and to check the design before building. This page records what was
checked, what confirmed the design as it stands, and the four refinements the research led to. The refinements have
been accepted into the design.

Design decisions are numbered (D1, D2, …) in the project's design notes. Where this page refers to one, it says in a
few words what the decision is, so the page stands on its own.

## 1. What was checked

| Area | Prior work reviewed |
|---|---|
| Household dashboards and their configuration | Home Assistant dashboards (views, sections and cards as configuration), its split between themes and design tokens, and its 2024 "Project Grace" retrospective on the weaknesses of its earlier dashboard layout |
| Plugin ecosystems (what to avoid) | The WordPress plugin and theme security record |
| WebAssembly plugin hosts | Extism and wazero hosts in production: Navidrome, a CMS plugin runtime, FrankenWASM |
| Agent and MCP surfaces | The Google Home MCP server, Home Assistant's built-in `mcp_server` compared with third-party full read-and-write MCP bridges, and the design notes for ESP RainMaker Neo's MCP support |
| Multi-display and e-paper systems | Tesserae, eink-dashboard and InkPanel: e-paper dashboards that render on a server, keep the client simple and refresh only when needed |
| Robotics and fleet dashboards (for the robotics seam) | Tassello (a ROS 2 web dashboard with panel and widget plugins), ORMI, OpenRobOps, Transitive Robotics |

## 2. What confirmed the design as written

- **Themes are data, never code (D11: a theme is a pack of design tokens, fonts, art, sounds and words; it runs
  nothing).** WordPress's worst security record comes from plugins and themes that run full PHP with no sandbox.
  Home Assistant's theme system is pure data (YAML variables over design tokens) and has no such record. D11 already
  takes the safe side of that split. We keep it, and the documentation will give this as the reason, not only
  describe the mechanism.
- **Layout is data, responsive by screen profile (D12: a grid per screen profile, with cards placed at a size).**
  Home Assistant's own 2024 "Project Grace" retrospective names its masonry view's unpredictable card placement
  across screen sizes as a standing complaint, fixed by moving to an explicit grid. D12's grid per screen profile is
  the fix Home Assistant had to retrofit; Den Dash has it from the start.
- **A sandboxed component tier with capability-gated host calls (D27 to D31: WebAssembly components with no files,
  no network except approved hosts, and time and memory caps per call).** Production WebAssembly plugin hosts
  (Navidrome, and a WordPress-style CMS rebuilt on Extism and wazero) converge on the same shape we had already
  tested: an empty filesystem by default, no network except an explicit allow-list, and per-call memory and time
  caps. One detail is worth adding to D30 (the per-call limits) explicitly: **discard the instance on any trap**,
  not only on a timeout. A WebAssembly guest that has faulted once is not safe to reuse. This is a small addition,
  not a design change.
- **Addressable, purpose-built displays (D32 to D37: each display is a named thing with a place, an audience and a
  purpose, and people, agents and automations can address it).** Tassello's per-device panels (desktop, tablet,
  phone), switchable by URL and addressable by other software, and the split in ORMI and OpenRobOps between a
  fleet-wide view and a per-robot view, are the shape D32 (named displays with their own audience and purpose) and
  D35 (displays addressable by people, agents and automations) already describe. This is independent confirmation
  from the robotics-dashboard world, not only the smart-home world, and a good sign that the seam points the right
  way.

## 3. Refinements to the design (additive; none changes a settled decision)

1. **D38: e-paper and battery displays render on the server, with conditional refresh.** Every display profile
   renders on the server to the exact bytes the client needs (an e-paper display already receives data, not code
   to run, under D13: cards return a view tree that Den Dash draws). Each rendered frame carries a content hash;
   a battery or e-paper client polls and re-draws its screen only when the hash has changed. Three independent
   e-paper dashboard projects (Tesserae, eink-dashboard, InkPanel) converge on this one mechanism, and without it
   the "e-paper glance" display template (D36) had no refresh mechanism specified.
2. **D39: design rules for the MCP tool surface (D18: agents connect through an MCP server bound to their
   grants).** Beyond authentication and grants, which are already specified, the surface itself should follow three
   rules seen across production home-automation MCP servers:
   - a discovery tool returns an actor's place and context in the same answer as its state, so no second lookup is
     needed to learn "which room" or "which display";
   - each tool's description names the sibling tool for the adjacent intent and says when not to call the tool it
     describes;
   - a model should never need to chain more than one lookup before an action.

   These came from contrasting Home Assistant's narrow built-in `mcp_server` with fuller third-party MCP bridges,
   and from ESP RainMaker Neo's own design notes. The failure they avoid is a model that inserts redundant calls
   before every action.
3. **D40: theme packs separate base tokens from semantic aliases.** Home Assistant's theme system went through this
   split: raw palette tokens (such as `--ha-color-primary-40`) versus purpose tokens (such as
   `--primary-text-color`), which are the ones most theme authors actually set. Components should bind to what a
   colour is *for*, not to its raw value, so that dark mode and re-theming never require touching component code.
   The theme pack format (D11) specifies this two-layer shape from the start instead of retrofitting it later.
4. **D41: the first two robotics-specific additions, for when a robotics pack is started.** This is not built in
   milestone 0; it is named now for whoever builds the robotics pack. The design keeps a deliberately thin seam for
   robots and embodied agents (D22: actors, typed capabilities, the event log and the MCP surface). Robotics and
   fleet dashboards that already exist (Tassello, ORMI, OpenRobOps, Transitive Robotics) all add the same two things
   on top of a generic actor-and-capability model once a robot is in the picture:
   - a **teleop** capability: bounded, time-limited direct control, distinct from the asynchronous "action" shape
     the other typed capabilities use (D14);
   - a **fleet** display template that aggregates many actors' state the way a single display shows one actor's
     (D32).

   Neither is needed for milestone 0's household and lab cards. Naming both now as the first concrete additions to
   the typed capabilities (D14) and the display templates (D36) means the robotics seam is checked against real
   prior art, not left abstract.
