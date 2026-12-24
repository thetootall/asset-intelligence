# Released migration compatibility

`0061_endpoint_software_indexes.sql` preserves the exact bytes released in
`c55350bfd5423150619f3899a9475d2b56ecfc66`. Do not edit this archived file.

The original installation backfill invokes per-record transaction advisory locks
for every installation in one transaction. At production scale those locks can
exhaust PostgreSQL's shared lock table. The pending migration now seeds the same
tables with set-based SQL before installing the normal rollup trigger. The final
schema and incremental maintenance functions are unchanged.

All application startup and deployment migration paths use
`schema_bootstrap::run_migrations`. Under SQLx's existing advisory lock, it selects
the archived migration only when version 61 is already recorded with this exact
archived checksum. SQLx then validates and skips that already-completed version.
Pending databases execute the repaired migration. Unknown checksums still fail;
stored checksums, accepted evidence, and completed backfills are never rewritten.

The PostgreSQL acceptance test covers a 40,000-installation pending database, an
actually-applied original migration, idempotent reruns, unchanged stored checksums,
rejection of an unknown checksum, and subsequent incremental maintenance.
