# Recipient source edition

> **Package v3 — December 17, 2026:** Source 3bcb999, migrations through 0087, Scheduler administration, collection-window controls, guarded cancellation, Group Activity reporting and coordinated two-replica web/controller availability. Database edition remains recipient-v1. See [VALIDATION.md](VALIDATION.md). **Not deployed.**

Source: [datasite-it/app-catalog at 3bcb999](https://github.com/datasite-it/app-catalog/tree/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager).

`application/` contains a prepared source context, not exports from a tenant. `application/recipient-build.json` records 388 file hashes, the source commit and edition. `prepare_source.py` reproduces the context from a clean checkout at the locked commit and rejects unexpected source contracts. `verify_source.py` rejects missing, altered or extra files.

The preparation makes six narrowly scoped changes:

1. Migration 0035 retains its table definition but removes the original organization's 430 approval proposal seed rows.
2. Root organization display name reads SAM_ROOT_DISPLAY_NAME; DSUS remains the internal root code.
3. A compile-time SAM_RECIPIENT_BUILD=1 disables organization-specific root custom attributes in all processes, including worker Jobs.
4. Recipient migration execution requires the protected recipient-v1 database marker created by the separate bootstrap Job.

5. The Docker context allowlist additionally includes config/graph-relationships.json, required by a current compile-time include but absent from the upstream allowlist. Scheduler and relationship defaults plus the four UI fixture files are copied explicitly.
6. The GET capability registry includes /api/insights/dashboard/groups alongside the existing insights read routes. Upstream registers its handler but omits this outer contract, causing even administrator requests to return 403. The handler's insights.read, evidence.read, collection.read, ad.read and root-scope checks remain intact. This correction is limited to the prepared recipient context.

The Docker build stage sets the compile-time flag. The initial v3 release uses one recipient binary for web, controller, workers and migrations; the runtime exposes independent worker pins for later reviewed compatible releases. The compiled connector-calls.json, scheduler.json and graph-relationships.json catalogs, all web assets, source contracts, migrations through 0087 and the upstream allowlisted quality runtime remain present. The source repository and its production deployment were not edited.

Because migration 0035 has a different checksum, this is an intentional separate fresh-install lineage. Do not mix it with original images, restore an original database into it, edit SQLx checksums or use it as an in-place production upgrade. Bootstrap and the recipient binary both reject an unmarked database.

The complete application remains present, including its broader navigation. This package does not imply that every optional data source, external integration or organization-specific workflow is configured for the recipient. New source revisions require a new reviewed manifest and migration compatibility decision.

Rust dependencies are locked by Cargo.lock. The upstream Dockerfile still obtains base images and OS packages at build time, so repeating a build later is not guaranteed to produce identical bytes. Record the resulting image digest and preserve the image; deploy by digest.

