---
title: cli Validation Guide
docType: guide
scope: repo
status: active
authoritative: false
owner: cli
language: en
whenToUse:
  - when a `tiangong-lca/cli` change is ready for local validation
  - when deciding the minimum proof required for command, session, artifact, test, or release-gate changes
  - when writing PR validation notes for `tiangong-lca/cli` work
whenToUpdate:
  - when the repo gains a new canonical validation command or wrapper
  - when change categories require different minimum proof
  - when the protected-branch or coverage contract changes
checkPaths:
  - docs/agents/repo-validation.md
  - .docpact/config.yaml
  - .gitignore
  - package.json
  - pnpm-workspace.yaml
  - pnpm-lock.yaml
  - .oxlintrc.json
  - bin/**
  - src/**
  - test/**
  - scripts/**
  - .github/workflows/**
  - .githooks/pre-push
  - scripts/docpact
  - scripts/docpact-gate.sh
  - scripts/install-git-hooks.sh
lastReviewedAt: 2027-01-03
lastReviewedCommit: 13514b96a7b341fa2156b84e4a44d368aa96d911
lastReviewedNote: 'Isolated Track B (feature/issue-674-rust-cli): decouple auth-identity-receipt subpath (B1) and add single-crate Rust CLI skeleton, rust-toolchain.toml, parity tests, and CI gate (B2).'
related:
  - ../../AGENTS.md
  - ../../.docpact/config.yaml
  - ./repo-architecture.md
  - ../../README.md
  - ../../DEV_CN.md
  - ../release-runbook.md
  - ../release-setup.md
---

# CLI validation

Validation proves current command behavior, service adaptation and installed artifacts. Source tests, synthetic protocol fixtures, authorized actual-service integration and native platform CI provide separate evidence. A passing local suite does not establish deployment authorization, publication or four-platform execution.

## Local gates

Use the exact Node and pnpm versions declared by `.nvmrc` and `package.json`, the single workspace/lockfile and existing TypeScript/Oxlint toolchain.

```bash
pnpm install --frozen-lockfile
pnpm lint
pnpm test
pnpm prepush:gate
```

The complete gate verifies bundled public rules, lint/typecheck and Data API consumers, peers, the independent package lane (verifying Gate 3 A3 retirement of the four npm TS library subpaths), independent launcher/entrypoint tests, full-source coverage and its exact 100% assertion. On the isolated Rust migration branch, the four-platform `rust-quality-gate` matrix additionally enforces `cargo fmt`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked --all-targets`, 100% Rust LLVM coverage on primary Linux, `test/rust-parity.test.mjs`, and zero-Node standalone bundle packaging/smoke via `node ./scripts/ci/package-rust-standalone.mjs` (`<= 40 MiB` binary ceiling, zero JS/Node files, SHA256SUMS, corrupted-asset/digest refusal, `--offline` blocking, native Rust `pcr --offline`, and loopback interruption recovery without replay). Never add coverage exclusions, ignore pragmas or weaker assertions to pass a refactor. Only the existing Windows-native and explicitly enabled service lanes may use their documented environment gates. Every pull request targeting main runs the four required jobs, including dependency-only, documentation-only and source-only changes. The summary rejects an incomplete or failed matrix. In four-platform CI (`.github/workflows/quality-gate.yml`), `scripts/ci/run-quality-gate.mjs` runs OS-independent static lint on the primary `ubuntu-latest/x64` tuple while keeping full `typecheck`, `peers:check`, `test:package`, `test:entrypoints`, `test:coverage`, and `test:coverage:assert-full` on all four required platform tuples, executing the isolated `test:package` lane concurrently with `test:entrypoints` + `test:coverage`.

`pnpm test:entrypoints` runs outside coverage instrumentation so native launcher and process IO remain independently exercised. `pnpm test:package` likewise runs independently; its source-free installed CLI uses native Node and production dependencies. The repository-only tsx loader orchestrates tests and is not a consumer runtime requirement.

The complete installed-package scenario has a five-minute aggregate test budget on all hosts, with elapsed stage diagnostics for dependency installation, packaging, launchers, recovery, business operations and reports. Per-process timeouts and all behavioral assertions remain required; this aggregate CI budget is not a product performance promise.

## Architecture and behavior regressions

`test/cli-layer-boundaries.test.mjs` checks all source-layer directions, presentation/composition ownership and the entire emitted literal runtime import graph. `test/cli-runtime-dependencies.test.mjs` rejects unreachable executable implementations; declaration-only emitted modules are not runtime workflows. New module splits must preserve both checks.

Test operation decisions through application ports and public command behavior. Keep precise parser, hash, scientific and recovery unit tests where they establish invariants. The private-journal regression binds legacy request/target key algorithms and exact receipt shapes; canonical-object and newline-bound artifact hashes are verified separately. Removing an unreachable workflow also removes only its exclusive IO tests, retaining its current algorithm assertions.

Root option tests verify leading `--json`, malformed/repeated separators and unchanged child argv. Core help/results and retained specialized protocols are tested according to the root discovery matrix, without wrapping child stdout. Existing giant protocol fixture suites are decomposed by responsibility as their assertions change; file moves do not justify weaker assertions or lower coverage.

## Model calculation artifact

`assets/model-result-kernel/manifest.json` pins the Platform source commit, the installed matrix dependency and the bundle digest. Use the exact Platform checkout and its frozen install. From that checkout run `pnpm dlx esbuild@0.28.2 src/services/lifeCycleModels/matrixCalculation/matrixWorker.ts --bundle --platform=node --format=esm --target=node24 --outfile=/tmp/model-result-kernel.mjs`. Compare the source digests and SHA-256 of the output with the manifest before accepting it. A kernel change needs matching Platform source evidence, a downstream digest update and actual installed CLI calculation coverage.

## Validation matrix

| Change | Required proof |
| --- | --- |
| Launcher, command parsing, help or results | Valid and invalid invocations, stdout/stderr and exit semantics, bounded JSON, artifacts and no-effect help; independent entrypoint tests. |
| Dataset query/content/validation | Eight-type capability differences, explicit version selection without fallback, pagination/filter binding (`limit + 1` `hasMore` probing with server-cap `id` existence probe and omitted `json`/`json_tg` projection on `list`/`versions` without `--fields content`), OAuth/access-token error propagation across `get`/`list`/`versions` (including single-attempt `401`-triggered refresh failures and `SUPABASE_ACCESS_TOKEN_VERIFICATION_UNAVAILABLE` service separation), fail-closed HTTP `404` array handling, single-attempt `TimeoutError`/`AbortError` handling, sanitized `DATASET_READ_FAILED` `httpStatus`/allowlisted `serviceCode`/`timedOut`/action-specific timeout guidance without raw upstream leakage, exact references, pure patches/translations and real SDK findings. |
| Flow reference properties | Singleton/array and non-positional ID resolution; invalid/duplicate IDs, missing targets, nonpositive/nonfinite factors and decimal values near one; unchanged input/uncertainty, separate schema/content verdicts, zero-dispatch create/save and maintenance refusal, package and native installed-consumer checks. |
| Dataset create/save/delete | Valid seven-type fixtures (`flow`, `process`, `model`, `source`, `contact`, `flowproperty`, `unitgroup`), create conflict/save missing refusal, actor/environment binding, content/multilingual/reference qualification, CAS `expectedContent`, stale state and role denial, `lciamethod` read-only regression, and unknown-outcome recovery without a second dispatch. |
| Model and Source operations | Exact source identities and conservation; independent create/save after generation; attachment byte snapshots, upload/readback integrity, partial references and separate Source save. Exercise exact-version downloads, invalid references, denied and interrupted streams, output conflicts, whole-batch cleanup and installed upload/save/download byte equality. |
| Review | One actual submission root and service-related scope, server capability discovery (`review capabilities`), strict fail-closed Web-v6 queue reads (`review list --role ... --queue ...`), package closure (`review package`) and PII-redacted workload (`review workload`), guarded pending draft save (`review draft save` enforcing `expectedState: 1`, `expectedCommentState: 0`, 64-hex `expectedRevisionChecksum`, and local TIDAS metadata validation), preserved legacy `review comment`, `review decide` Web sign-off guidance on `CLIENT_CAPABILITY_MISSING`, rejected-record resubmission and same-request recovery. Administrator assignment/finalization stays separate. |
| Authentication/environment | Production/custom/headless destination separation, local versus live observations, OAuth/session and redaction tests, standalone identity-receipt parser and no replay after output failure. |
| Protected maintenance | Exact plan/actor/state/approval bindings, complete census, no-effect preparation, one-shot admission, original-attempt recovery and independent verification. |
| Public libraries/runtime/PCR/Study | Contract and architecture tests, exact package exports/assets, declaration and independent installed-consumer proof; preserve each specialized protocol. |
| Package/toolchain/release automation | Frozen install, rules/consumer scan, peers, package/native entrypoints, full coverage and the full gate; four-platform CI for release qualification. |
| Documentation only | Route affected paths, review current contracts, strict config and enforced staged/committed Docpact lint; verify changed executable examples. |

## Cleanup and package boundaries

Retired business roots and generic Dataset routes reject with exit 2, empty stdout and structured `UNKNOWN_COMMAND` stderr before transport. `test/cli-retired-entrypoints.test.ts` checks namespace/help/execution forms; the native installed business lane repeats the rejection alongside successful current commands.

`test/fixtures/retired-cli-modules.json` identifies removed workflow module stems. The package contract rejects their JavaScript, maps and declarations in the actual tarball. Removed workflow-only tests and fixtures are not current contracts. Tests for current validation, science, authorization and recovery stay with their actual owners; test coverage does not prove production reachability or documentation accuracy.

Contract extraction must preserve actual SDK/schema/methodology/rule content. Current `dataset <type> contract` has no retired context-pack or file-writer workflow. Field validation reports missing annual evidence without filling quantities from reference amounts or default units, and never uses historical trace metadata to waive a blocker. Malformed values and multilingual paths remain diagnosable on the unchanged payload.

Multilingual validation projects the SDK's `duplicate_language_entry` at the exact repeated entry. Exercise public validation, native create/save, package QA, and ordinary maintenance apply with a packed SDK. Maintenance checks pending desired content before dispatch and preserves historical before-images and recovery hashes. Model projection appends provenance to an existing same-language comment and preserves its prose.

Support-dataset classification regressions (`test/dataset-classification.test.ts`) verify that `source`, `flowproperty`, and `unitgroup` apply preserves single-object `common:class` and single-entry named-array `common:classification` containers plus metadata, blocks empty/malformed/multi-entry arrays without mutating input rows, and retains multi-level array paths and sibling metadata on non-singleton types.

## Mutation and scientific proof

The positive Dataset suite uses complete synthetic Flow/Process/Model/Source/Contact/FlowProperty/UnitGroup content and default schema, business and reference admission (`test/cli-dataset-positive.test.ts` and `test/cli-support-dataset-write.test.ts`). Only HTTP responses and private intent directories are isolated; an injected passing validator is not positive-admission evidence. Preserve exact candidate bytes, identities (`flowPropertyDataSet` / `unitGroupDataSet` included), multilingual `duplicate_language_entry` and UnitGroup unit/reference checks, and readbacks through create, local patch (on five editable types), validate, save, stale-content rejection and allowed deletion, while confirming `lciamethod` remains read-only.

Content-bound identity verdict admission regressions (`test/identity-verdict{,-drift,-cli,-validation}.test.ts`) verify Product Flow, Waste Flow, and Process `identity-preflight` / `identity-verdict` / `create` (`--dry-run` and `--require-identity-verdict`), Elementary Flow exclusion (`IDENTITY_ADMISSION_TYPE_EXCLUDED`), rejection of client-side `create_new` shortcuts and unsupported `dataset batch-apply` manifest/operation/nested `extraData` identity-admission fields (`CAPABILITY_UNSUPPORTED`), lowercase canonical UUID enforcement, `reuse`, unreviewed `manual_review`, and insufficient-search fail-closed refusals with complete provenance and bounded-search disclosure in both JSON and human output, all drift/TOCTOU-expiry/backward-clock/future-`reviewedAt`/tamper/already-expired-issuance guards (including through the production `datasetWriter` transport wrapper and concurrent OAuth actor-switch protection), human-by-default vs explicit Product/Waste Flow `preauthorized_agent` provenance disclosure (`hostContractPin`), and original-attempt no-replay journal recovery restoring `data.identityAdmission` while isolating different-content unresolved attempts using purely synthetic inputs.

Process allocation checks use actual pinned SDK documents and exact Flow evidence. Prove Input/Output Product/Waste eligibility, Elementary refusal, stale/forged/missing evidence denial before mutation, and exact UUID/version/body binding across `--reference-documents`, online `--checks schema,business,references` (without local spoofing of unreadable remote Flows), and guarded `create`/`save` (`test/process-allocation-validate-routing.test.ts`), while verifying hard schema/authoring/content/allocation failures stay `validation_failed` alongside unresolved allocation evidence. Result generation validates emitted payloads unchanged, preserves source-instance/exchange provenance and weighted allocation conservation, and reports unavailable qualification explicitly. Three-decimal allocation uses deterministic largest remainder and reports its bounded rounding error.

Create never becomes update, save never becomes insert, and missing exact reads never select latest implicitly. Ordinary save retains server content CAS. Model writes and deletes disclose preflight-only comparisons where the service offers no revision parameter. A dispatch with uncertain effect preserves its original request; neither command repetition, a new output path nor missing reply templates permit replay. Source uploads and Model generation never implicitly save content.

Typed CLI input, identity, Flow lookup, and result-group regressions (`test/{bin,cli-command-files,cli-dataset-positive,model-result-group,process-flow-reference-names}.test.ts`) verify chunked split-multibyte `stdin` handling and `INPUT_READ_FAILED` vs `INPUT_INVALID_JSON`, pre-I/O create UUID rejection (`IDENTITY_INVALID`) while preserving historical exact reads, partial Flow lookup diagnostics without leaking raw upstream errors, Process `--fields model_id,model_version`, and strict Model result-group `model_version`, `referenceToResultingProcess`/`submodels`, and recovery member checks.

Ordinary maintenance tests retain complete PostgREST exact-count traversal, read-only adaptive page-size halving on transient `521`/`502`/`503`/`504`/timeout responses down to floor `50` with bounded retries, read-only mid-run OAuth session refresh on expiring or HTTP `401` `GET`/`HEAD` requests (zero mutation retry), owner/state/target/plan closure, content drift checks, reference closure, durable progress and audited platform-command/RPC transport. Derivative rebuild admits only the reviewed exact Process scope and reports accepted/queued separately from verified completion. Retired repair entrypoints, flags, scopes and packaged modules must be absent or rejected before IO. Never substitute SQL, service-role, raw REST writes, queue calls or generic fallbacks.

## OAuth and public primitives

OAuth regressions cover PKCE/state/exact loopback callbacks, `prompt=login`/`login_hint` authorization parameters, immediate authorization URL visibility on stderr, fail-closed `AUTH_ACCOUNT_MISMATCH` verification before session persistence, masked identity output (`redactEmail`), localized self-contained callback HTML (`Accept-Language` negotiation, zero-JS language switching, and non-reflection of untrusted query/path values), private atomic session storage, token rotation before profile success, expiry and refresh locking, terminal rejection versus transient failures, concurrent state drift and safe redacted errors. Headless tokens require explicit complete targets, online identity checks and process-only caching. Credential, provider-message and session-path leakage is forbidden. [Live-account testing](live-case-testing.md) requires separate explicit authorization; deterministic gates contain no live account credentials.

Loopback regression tests leave a separate TCP preconnection open while the browser receives the complete localized callback response, verifying that login settles and closes the spare connection and that timeout also terminates with a spare connection open.

Public receipt parsing retains exact safe fields and object identity. CommandSpec execution remains shell-free and bound artifacts are rehashed. Batch scheduling retains claim-time identity/content/policy/resource binding, bounded concurrency and timers, FIFO key ordering, fatal-claim closure, awaited event delivery and drainage of in-flight work. A canonical run directory remains one cross-process lock domain; changing identity cannot bypass it. Public-library architecture, declaration and ESM/CJS/bin consumer tests stay independent of business command cleanup. The core CLI runtime import closure excludes the Batch facade and scheduler; shared lock and public lock functions/errors retain identity and lock-domain behavior.

## Specialized runtime and Study proof

Runtime/PCR qualification preserves exact manifests, trusted source and asset hashes, supported ABI/platform detection, private cache publication, leases/prune, one-use host IPC, shell-free execution and abort/drain semantics. Existing no-Node POSIX/PowerShell bootstrap pairs remain supported; local POSIX checks do not qualify Windows behavior.

Study tests exercise the contained owner codecs/renderers and exact selected API versions, explicit capabilities, private pre-dispatch intents and immutable recovery journals. Preserve actor/client/destination binding, original-request recovery after lost or rejected-success responses, current permission refusal, task polling/cancellation, original finalization and current state distinction. Signed exports use independent trusted anchors, exact owner rendering and immutable artifact publication; retain valid older journals and offline signed formats. Source-qualified fixtures do not grant hosted activation or professional approval. Unicode/config/evidence limits come from the owner validator, not a new consumer policy. The specialized [Study contract](study-cli-contract.md) owns exact formats and qualification boundaries.

## Review-result and discovery regressions

Core help must distinguish text and machine output for each advertised action, expose complete root `--help --json` `commandMetadata` and copy-pasteable `examples`, provide deterministic closest-command `nextActions` for unknown non-retired commands/actions without altering retired-entrypoint empty stdout, emit structured JSON errors on `stdout` when active commands run with `--json`, reject unavailable options before IO, expose actual action defaults and preserve canonical operation names for subgroup discovery and errors. Retained tools remain discoverable under their independent protocols. Output tests compare same-condition missing/invisible categories, unknown-count pagination, verified deletion continuations and attachment-preview templates.

Search regressions exercise all five searchable types (`flow`, `process`, `model`, `source`, `contact`) with administrative information before and after the canonical information node, preserving structured multilingual names and Source/Contact short names while keeping missing or malformed canonical nodes `null` without borrowing unrelated nodes or adding per-candidate reads.

Write qualification distinguishes contract-backed no-effect refusals from unconfirmed effects. Safe codes/categories and original rejected receipts must survive fresh-process recovery without replay; raw service messages and credentials never enter the result or journal. Network loss, unrecognized/malformed/5xx acknowledgments and mismatched or mixed decision receipts remain unknown. Exercise lock errors through their CLI conversion while retaining public class identity and locking tests. Source-free installed tests establish client behavior separately from actual service transaction proof.

Review refusal fixtures use the service's actual root ownership, approved dataset, and reviewer assignment codes. A reviewer decision can return HTTP 200 with a failed item bound to the requested review. Test that item's rejection and recovery through a fresh CLI process. Reference access or ownership checks can fail after earlier reference writes, so their receipts remain `unknown`.

Exercise a committed submission with its response dropped in an isolated stack. A fresh CLI process with the original input must recover the exact review ID through the read-only receipt query. Verify one submit attempt and one database submit audit. If the lookup cannot establish a unique ID, report `unknown`.

The installed Review fixture verifies that the exact OAuth route refusal retains HTTP 403, code 42501 and its fixed reason for submit and read. A fresh CLI process can read the same recorded refusal without sending another submission. Source tests also exercise expired credentials, generic and malformed responses, network failure and 5xx. Only allowlisted fixed reasons may enter output or the mutation journal.

## Actual service and installed qualification

The installed business lane (`test/helpers/cli-business-installed.ts` and `test/helpers/cli-support-business-installed.ts`) runs outside the source checkout and covers seven-type writes/readbacks (five reviewable types plus `flowproperty`/`unitgroup` CRUD and `lciamethod` read-only rejection), Review, Model generation/alias followed by independent Process create, Source transfer followed by separate save, completed-result reuse and recovery in fresh processes. Its protocol backend establishes administrator stages separately and does not represent deployed transaction or permission proof.

Actual-service testing uses an explicitly owned disposable non-production environment, unchanged Database migrations/Edge source and real Auth users. Test roles, support data and Storage policies are setup facts; CLI processes receive no service credentials. Record source identity, fixture setup, observed requests/readbacks, failures and cleanup receipts separately. Browser OAuth, hosted authorization, production deployment and four-platform CI are additional qualifications. Private inputs and raw outputs stay outside Git.

## Branch-deletion-only hook exception

The pre-push hook skips local gates only for a complete, verified stream deleting existing branch refs. Tags, source/mixed updates, malformed or empty input, TTY input and classification failure retain Docpact and the full gate. The deletion classifier and hook fixtures must prove forwarding, no source writes and fail-closed behavior; no environment shortcut selects the exception.

## Documentation and handoff

```bash
scripts/docpact validate-config --root . --strict
scripts/docpact lint --root . --staged --mode enforce
```

The pre-push wrapper resolves the actual comparison refs and runs those checks before `pnpm prepush:gate`. Refer to the wrapper for explicit base/head overrides. Record current source identity, exact commands/results, unexecuted environments, review/integration status and temporary-resource disposition in the owning Issue/PR. Documentation describes requirements and current behavior; it does not accumulate per-release execution logs.

## Version-bound source profile (CLI #312)

Each published CLI version maps to exactly one source identity; no version may choose freely between identities:

- `<= 0.1.14` (legacy): repository `tiangong-lca/tiangong-cli`, repository id `1194220834`, owner id `199785309`, tag ref `refs/tags/cli-v<version>`.
- `future versions` (current): repository `tiangong-lca/cli`, repository id `1194220834`, owner id `327771381`, tag ref `refs/tags/cli-v<version>`.

The repository id is the continuity anchor across the migration (identical on both sides); the owner id differs and the legacy owner id stays bound only to historical evidence. Mixed fields across the two profiles are rejected. `scripts/ci/release-context.sh` enforces the current profile (name, numeric repository/owner ids, tag-ref dispatch binding) and is executed against real git fixtures by `test/workflow-release-context.test.mjs`; the verifier enforces the same profile through certificate OIDs, exact SAN/issuer, signed workflow/source/event/builder fields, one tarball subject and one resolved dependency. CT and Rekor remain mandatory.

Publication floor: new-identity publication (tag creation and release) requires a version above the frozen legacy ceiling `CLI_LEGACY_LAST_VERSION` (0.1.14), as classified by the shared `scripts/ci/repository-identity.ts` helper via `scripts/ci/check-publication-floor.cjs`. The publish release-context guard rejects legacy-ceiling versions for both tag pushes and exact-tag dispatch, and the tag-creation automation enforces the same floor before creating `cli-v*` refs, so an unused lower/backport version can never be published under the current identity and become unverifiable. This rule does not select the next release version; unchanged-version main source PRs remain no-release. Historical tags and registry packages stay immutable.

The event SHA and workflow-definition SHA are separate facts (`github.sha` and `github.workflow_sha`). Both tag pushes and exact-tag dispatch must match the resolved release commit; a moved tag or divergent workflow fails before publication. The workflow regression reads the actual YAML-to-shell bindings so one SHA cannot be substituted for the other. The shared source policy is loaded as ESM by the private CommonJS helpers without requiring a build or application runtime imports.

Git-backed test fixtures must clear inherited repository routing (`GIT_DIR`, `GIT_COMMON_DIR`, `GIT_WORK_TREE`, index/object paths and prefix) before running Git or release-shell commands in temporary repositories. Preserve scoped configuration/credential inputs. The release-context suite exercises a foreign Git hook environment and verifies its config, HEAD, index and files remain byte-identical. This isolation is required when the suite runs from the pre-push hook in a linked worktree.

Local Model validation must cover editable input snapshots, dependency closure without automatic providers, aggregate backgrounds without double expansion, `dataset model preflight` (`test/model-preflight.test.ts`: `ready` with `unmatchedByMethod` and `Next` continuation preserving explicit runtime flags `--offline`/`--engine`/`--static-cache`/`--timeout-ms` with shell quoting, `blocked` with non-zero exit and zero Run directories created, invalid inputs, and engine/protocol failures), whole-process timeout/no retry, exclusive Run directories, compact artifact replies and normal method-specific sparse characterization. Setup must verify engine/cache before saving, preserve configuration on failure, avoid forwarding credentials and support read-only checks. Saved Run retrieval must join original axes and values without recalculation or online validation, preserve full output artifacts and reject corruption. Check the native result’s existing prepared-artifact digest before joining saved axes; changing an axis while retaining the model identity must fail. This integrity check is internal to generated Runs and adds no caller-maintained hash or dependency on current runtime configuration. Private real-background probes supplement synthetic numerical oracles; neither replaces native distribution qualification.

Global `--offline` and stateless `library` regressions (`test/offline-guard.test.ts`, `test/library.test.ts`, `test/library-store.test.ts`, `test/library-export-lci-gate.test.ts`) verify that `--offline` strips only before `--`, allows offline commands, and fails closed with `CLI_OFFLINE_NETWORK_BLOCKED` (exit `69`) and zero `fetch` calls across `library pull-tiangong`, remote `dataset` reads, `doctor --online`, and direct HTTP helpers; and that `library import|search|inspect|export-lci|pull-tiangong` maintain SQLite WAL/FTS5 (`unicode61` + `trigram` + 1–2 char CJK `INSTR()` fallback) search, fail-closed `export-lci` gates (`LIBRARY_EXPORT_FORBIDDEN`, `LIBRARY_UPR_REQUIRES_SOLVE` for ordinary UPR processes with unexpanded technosphere flows, `LIBRARY_LCI_INCOMPLETE_EXCHANGES` for missing/non-finite elementary amounts, unresolved `flowType`, or missing unit identities, duplicate elementary exchange aggregation, `prepareModel` compatibility), public Flow/FlowProperty/UnitGroup resolution on `pull-tiangong` with `'Unresolved'` fallback, and clean `DatabaseSync` handle teardown.

## Local HTML report qualification

Run `node scripts/report-browser-smoke.mjs <new-output-directory>` after building, with the existing pinned Playwright Chromium installed (`pnpm exec playwright install chromium`). This separate rendered-browser check verifies offline brand assets, graph selection/zoom/full screen, foreground/background styling, responsive detail placement, exchange-row and edge linkage, the collapsible process inventory, contribution links and scenario chart data, mutually exclusive Chinese/English content and localized page title/controls, table filtering, print restoration of all rows/details, actual PDF bytes, mobile overflow and no-JavaScript content. It retains HTML/PDF/screenshots and a receipt for review; the caller owns retention/cleanup. Package tests render the shipped synthetic example with native Node outside source, without a browser runtime dependency. Input/security/output behavior remains in the full source coverage gate. Browser proof is host-specific and does not establish other native platforms or scientific validity.

### Local Model installation

Exercise `test/model-install.test.ts` with the existing full gate. Corrupted or changed archives, unsafe paths, incomplete method-cache inventories, unsupported hosts (including musl), mismatched package targets and native-check failures must leave prior configuration intact and remove only the new owned installation. Public command tests require local filesystem/archive errors to return environment guidance, without directing callers to authentication or remote services. A native package case must start with empty CLI state and deny network plus developer library/cache paths, then install, check, prepare, calculate and inspect saved results. Synthetic foreground records and real background acquisition remain distinguishable; sparse method applicability is not an incomplete score. Exercise platform selection for macOS ARM64, Linux glibc x64/ARM64 and Windows x64, including the Windows `.exe` entrypoint and rejection before filesystem changes on unsupported hosts. Packaging and execution on one OS do not qualify the remaining targets or a public release.

## Isolated annual-projection candidate replay

Build a reviewed candidate in its own worktree with the pinned toolchain and frozen lockfile. Select the candidate by its absolute launcher path; do not install it globally or modify the default CLI executable. Keep candidate validation artifacts and input copies in a separate working directory. Version publication remains the release workflow's responsibility.

```bash
node /absolute/candidate-checkout/bin/tiangong-lca.js dataset process validate --input process.json --reference-documents references.json --checks schema,business --json
node /absolute/candidate-checkout/bin/tiangong-lca.js dataset process save --input process-save.json --dry-run --json
```

The second command uses the existing explicitly selected account/environment and performs authenticated reads only. Actual-account replay remains subject to the live-case authorization contract; synthetic HTTP tests do not establish production admission. Keep a checksum of input and expected-content files before/after replay, record the exact candidate commit and validation output, and compare unrelated blockers separately. Never rewrite a deployed dataset or methodology merely to obtain a passing replay.

Exercise equivalent unit labels, the exact quantity in scientific notation, mismatched scales and conflicting parenthetical labels through both Process validation and dry-run save. Test the built launcher with isolated HTTP fixtures. Assert unchanged payloads, no write or intent during dry run and explicit rejection of unsupported annual text. A result with no applicable annual check cannot establish unit agreement. Keep projection checks for the exact reference chain and unrelated defects.

The annual-volume tests cover English and Chinese missing-data markers separately, paired together and mixed with an actual quantity. A marker must fail annual analysis and offline admission in both modes. A measured 9999 remains valid and unrelated schema errors remain visible.

The annual-volume suite exercises both Platform projections through real schema/business rules, exact Flow/FlowProperty/UnitGroup evidence, bilingual derivation, malformed/contradictory assumptions, immutable candidate content, guarded dry-run, save/readback and no-repeat recovery. Offline `dataset process admit` regressions (`test/process-admit.test.ts`) verify consolidated batch reports across schema, content hygiene, flow-name admission against `--reference-documents`, batch `(id, version)` duplicate collisions, `--output` report writing on both passing and failed admissions, and explicit opt-in `process-metadata-unknown-annual.v1` (`annualSupplyOrProductionVolume: []` with honest `ruleVerification: false` while default strict validation stays unchanged). Inventory triage regressions (`test/inventory-triage.test.ts`) verify exact SDK-to-CLI parity on `inventory_triage.v1` normalized inputs, unchanged schema/business validation verdicts under `validate --inventory-triage`, unit-aware liquid-water closure and boundary controls, impact-property/reference-sign/elementary-policy/freight/PM/reagent/isotope/land fixtures, read-only default execution with zero saves, and atomic local `--apply` preimage verification rejecting stale drift without writing files. Elementary-flow role & direction regressions (`test/elementary-flow-direction.test.ts`) verify canonical `1.*`/`2.*` vs unmapped `3*`/`4` classification rules, same-process/cross-process/cross-Flow-revision conflicts, consistent-but-wrong direction, resource/emission/product/waste role confusion, non-elementary Product/Waste reuse, intentional CO2 capture/uptake without direction or sign reversal, exact-zero vs finite sub-epsilon/negative observations, malformed direction and non-finite amount separation, editor vs public_release scope manifests (rejecting foreign drafts, incomplete scans, stale candidate hashes, baseline/rule drift, and stale prior reports), deterministic finding identities across repeated runs, and integration through both `dataset process validate --elementary-directions` and `dataset process check-elementary-directions`. Single-process `dataset batch-apply` regressions (`test/dataset-batch-apply.test.ts`, `test/dataset-batch-apply-hardening.test.ts`) verify JSON/JSONL manifest validation, bounded per-target serialized concurrency with settled worker draining on fatal errors, locked private (`0600`, non-symlink) WAL-compacted checkpointing without replaying succeeded or unknown/dispatched writes and blocking subsequent same-target ops after unknown prior outcomes, dynamic per-dispatch OAuth refresh and retryable gateway `401` classification, mandatory server CAS (`expectedJsonOrdered`) for non-model `save`, preflight `expectedJsonOrdered` comparison plus `json_tg` preservation (`casEnforced: false`) for `model save`, and optional post-write readback verification. Additional Tier-2 hardening suites cover `withStateFileLock` cross-process reclaim races and same-process sibling serialization (`test/state-lock.test.ts`), singleflight concurrent `401`/`403` OAuth refresh coalescing (`test/oauth-refresh-coalescing.test.ts`), and `release` signed-URL redaction/protocol/size-bound enforcement (`test/lca-release-download-security.test.ts`). Native launcher tests use an isolated protocol server and make no production requests.

### Process exchange Flow names

Run the public Process validation and create/save commands against controlled transport evidence for a Process with no allocation and multiple references to the same Flow. Confirm an incorrect later occurrence reports its exact path and sends zero mutation requests. Check a valid Process spanning exact versions, missing or conflicting Flow evidence, ordinary maintenance and a multi-Process bundle that refuses before submission. Verify `.retry(false)` single-attempt ownership, transient-only bounded exponential-backoff retry (`408`/`429`/`5xx`/`400+57014`/transient transport), immediate fail-closed behavior with zero OAuth replay on `403`/`42501`, `404` arrays/body-reset, permanent TLS/abort errors, malformed `200` replies, and fatal auth worker cancellation, bounded lookup concurrency propagation (default `6`, configurable `1..20`) across validation and final write admissions, and explicit pre-dispatch zero-write evidence (`stage: "preflight"`, `dispatched: false`, `acknowledged: false`) without creating an `unknown` mutation journal. Verify Model generation composes the selected Flow names and conserves quantities; a local build with missing documents must report unresolved qualification. The packed and installed CLI must resolve the published SDK name profile.

`test/lifecyclemodel-input-guards.test.ts` must cover local filename/body UUID and version disagreement and missing local body version; retain the remote fallback tests in `test/lifecyclemodel-resulting-process.test.ts`. Connection cases must cover both declarations, Flow-version checks independent of Process versions, omitted legacy fields, disabled factor-zero edges, same-Flow dual dominance, and actionable rejection of schema-valid different-Flow mappings. Quantity cases must cover conflicts in allocated and unallocated active groups, variable-referenced exchanges requiring evaluated static inventory, and unused mathematical metadata remaining admissible. Retain successful static projection and existing exact-basis cancellation regressions.

Run `node scripts/ci/prove-lifecyclemodel-input-guards.mjs --out-dir <evidence-dir>` against the candidate public launcher. For a separately selected legacy launcher, use `--cli-bin <launcher-path> --expect legacy`. This proof must use synthetic local inputs without source-module imports, credentials or network access, and retain actual command outputs, exit codes, runtime identity and artifact evidence. Inspect the emitted evidence before reporting a pass; the script's presence and unit-test assertions alone do not establish public-runtime qualification.
