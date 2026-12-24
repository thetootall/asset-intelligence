# Connector engine — presenter notes

![Connector engine exploded view](EUX-5334-engine-exploded.png)

Use this illustration after introducing configuration profiles and before demonstrating a new collection job. Insert the PNG as a picture and preserve its aspect ratio; do not stretch it to fill a widescreen slide.

Walk through the five layers:

1. **Source profile:** open Sources / Setup, Shape, then Edit JSON configuration. Show settings and api_calls. Permissions and provider credentials remain separate.
2. **Frozen job:** compare a saved profile with a job's recorded configuration. New jobs capture effective settings and recipes; resume and follow-ups use that snapshot.
3. **Request engine:** point to runtime ID/window/period/page bindings. Preview validates the typed recipe; supported fields do not permit arbitrary URLs, methods or shell commands.
4. **Provider adapters:** distinguish Graph v1.0/beta, Defender, Jira, Jamf and the read-only Exchange command. Secret references resolve through the worker identity; tokens stay outside JSON.
5. **Accepted evidence:** show staging, checkpoints, receipts and database provenance. A saved configuration or queued job is not accepted evidence. Reports consume recorded data rather than silently recollecting it.

The provided PNG is copied without alteration from EUX-5334-JSON-review. Its “Draft PR #128 • Tested • Not deployed” banner and 79 recipes / 22 exported profiles footer describe the original review illustration; they are not live rollout evidence or a promise that every provider is configured in a recipient tenant. Package v3's current source and actual checks are in ../VALIDATION.md and ../CURRENT-ARCHITECTURE-AND-MCP.md.

December 17 presenter addition: show the versioned Scheduler, shared event windows, bounded Endpoint preparation and Group Activity alongside this historical illustration. See [current optimization notes](../OPTIMIZATIONS-AND-REPORTING.md).
