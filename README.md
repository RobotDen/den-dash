# Den Dash

Den Dash is a self-hosted dashboard for the screens around a home or a home lab: a wall panel in the kitchen, a
board in the dining room, a console next to the rack, an e-paper glance by the door. One small binary serves every
display, each with its own people, scenes and cards, and runs on a Raspberry Pi or in a Kubernetes cluster without
a database or language runtime to install. Almost everything beyond a small core is a plugin: themes and layouts
are data-only packs, cards and integrations with real logic run as sandboxed WebAssembly components, and agents
and larger systems connect from outside through the same permissioned API. The project is at its very start; there
is nothing to install yet. It is licensed under Apache-2.0, and contributions are welcome under the rules in
[CONTRIBUTING.md](CONTRIBUTING.md).
