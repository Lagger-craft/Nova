# Agent capabilities in Nova (MCP, scoped permissions, voice, git publish)

Integrates into Nova the agent-side capabilities the user needs: MCP server
management (Supabase), per-folder permission scoping, voice driving the agent
session, and git publish flows (push/PR with explicit consent).

## Specs

- **S1** (folder-scoped editing): "que tenga permitido editar archivos y crearlos. Pero solamente en una carpeta en especifico como la de Projects. Ya que hay clono lo que tengo en github que es para trabajar"
- **S2** (docker read-only): "que tenga permisos para ver docker, pero no para borrar contenedores"
- **S3** (voice-first): "La idea esque sea todo con el habla"
- **S4** (summarized replies): "al momento de darme la repuesta de lo que modifico solo me de la lista resumida de lo que se implemento y si las pruebas foram aprovadas" — harness/Gentle Shell behavior; no Nova work (Log L3).
- **S5** (publish with consent): "en el caso que le d e el permiso para subir al repo en donde este trabajando en conjunto y hacer una pull request, o hacer un commit push o subirlo a una rama extra en un repo personal en el caso de trabajar un proyecto propio"
- **S6** (MCP / Supabase): "necesito que pueda trabajar con mas herramientas ya que quiero que pueda interactuar con SupaBase ya que tengo proyectos que tienen que tener base de datos propias y quiero que pueda crearlas ella misma" + "Tambien que ocupe mcp"

## Tasks

| ID | Specs | Route | Commit |
| --- | --- | --- | --- |
| T1 | S6, S2 | worker: MCP management UI on Integrations › MCP (add/edit/remove via `gentle-shell mcp add/remove`), Supabase preset; pure arg-builder in gentle-core with tests; both locale files | 0cf08011 |
| T2 | S1 | worker: per-workspace default permission mode (folder-scoped resolution of permission-mode.json) | 6e476a20 |
| T3 | S3 | worker: voice dictation wired into the agent session composer (existing voice/ STT → SessionView submit) | c5b63733 |
| T4 | S5 | worker: confirmation dialogs on push/commit/pull actions | 398c76fd |
| T5 | S5 | worker: pull request creation flow (gh CLI) in git/history surfaces | pending |

## Log

- **L1** (verbatim request): "Podemos mejorar el asistente para que tenga permitido editar archivos y crearlos. Pero solamente en una carpeta en especifico como la de Projects. Ya que hay clono lo que tengo en github que es para trabajar. Ademas que tenga permisos para ver docker, pero no para borrar contenedores. La idea esque sea todo con el habla, pero al momento de darme la repuesta de lo que modifico solo me de la lista resumida de lo que se implemento y si las pruebas foram aprovadas, en el caso que le de el permiso para subir al repo en donde este trabajando en conjunto y hacer una pull request, o hacer un commit push o subirlo a una rama extra en un repo personal en el caso de trabajar un proyecto propio. Tambien que ocupe mcp Ya que necesito que pueda trabajar con mas herramientas ya que quiero que pueda interactuar con SupaBase ya que tengo proyectos que tienen que tener base de datos propias y quiero que pueda crearlas ella misma."
- **L2** (scope decision, verbatim): "Puedes hacer la integracion con Nova ya que es lo que necesito que ella haga. Ya se que gentle-shell lo tiene y es fantastico."
- **L3**: S4 (summarized replies + test results) is agent-harness behavior, not a Nova feature; nothing to build in Nova. Exploration evidence: Nova already has voice infra (features/voice/), MCP page is read-only (settings/pages/integrations.rs:17-34), no per-folder permission scoping, no PR creation, push/commit run without confirmation.
