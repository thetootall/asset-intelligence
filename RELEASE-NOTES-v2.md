# Collector recipient package v2

December 11, 2026 · Source 6f1fd5886714acfc8c6f4aa6b2ec5c432c9c4643 · Not deployed

This release replaces the November 27 source baseline with the reviewed collector architecture and MCP capabilities while retaining the existing Collector and Administration browser experience.

- Bundles 365 hashed source files, the connector call recipe catalog, current web assets and migrations through 0082.
- Includes full JSON profiles, frozen job configuration, bounded recovery, M365 retained captures, Defender identity evidence and optional Jamf integration from the current source.
- Requests MCP resource security-group claims and exports the three access-group IDs into the runtime configuration. Explicit application feature grants and client/user enablement remain required.
- Uses schemaVersion 2 with webImage for web/migrations and collectorImage for controller/workers. Both initially use the same reviewed v2 recipient image. Future separate pins need compatibility checks.
- Adds an optional Bicep module for worker access to one existing provider secret. No credential or third-party integration is configured automatically.
- Includes the supplied EUX-5334 exploded engine PNG unchanged, with presenter walkthrough notes.

Package version and database edition are different. The recipient-v1 marker remains in use because the schema-only migration 0035 and recipient isolation contract are preserved. Never substitute the original production image or database.

Use [DEPLOYMENT.md](DEPLOYMENT.md) to convert the old configuration. [VALIDATION.md](VALIDATION.md) records completed checks and limits. The v1 ZIP and original validation record are retained as historical artifacts. Azure/Entra, image publishing, live collection and production were not changed.
