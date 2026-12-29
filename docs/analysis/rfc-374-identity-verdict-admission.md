---
title: 'RFC: Content-Bound Identity Preflight and Human Verdict Admission for New Flow and Process Drafts (CLI #374)'
docType: reference
scope: repo
status: active
authoritative: false
owner: cli
language: en
whenToUse:
  - when designing or reviewing content-bound identity verdict admission for new Flow or Process owner drafts
  - when aligning Foundry, Skills, or CLI callers with CLI 0.2.0+ `identity-preflight`, `identity-verdict`, and `dataset flow|process create` admission semantics
whenToUpdate:
  - when the identity preflight, verdict receipt schema, provenance rules, or create-time verification contract changes
checkPaths:
  - docs/analysis/rfc-374-identity-verdict-admission.md
  - src/application/identity-verdict.ts
  - src/application/dataset-write.ts
  - src/commands/dataset.ts
lastReviewedAt: 2026-12-29
lastReviewedCommit: 6a6d579354beae09438c4558f1d6d997a10e32e0
lastReviewedNote: 'Aligned RFC #374 with the implemented CLI 0.2.0+ identity-preflight, identity-verdict, and dataset flow|process create verdict admission contract.'
related:
  - ../AGENTS.md
  - ../agents/existing-runtime-contract.md
  - ../agents/exact-reference-intent-contract.md
  - ../interfaces/datasets/README.md
---

# RFC: Content-Bound Identity Preflight and Human Verdict Admission (`tiangong-lca/cli#374`)

## 1. Context & Problem

In CLI `0.1.22`–`0.1.28`, `flow identity-preflight` and `process identity-preflight` were part of the retired pre-0.2.0 command family, and even then had no public mechanism for an operator to bind a reviewed `distinct` / `reuse` verdict to an exact candidate set and have the new owner-draft creation path verify it. In CLI `0.2.0+`, dataset creation uses `tiangong-lca dataset <type> create --input <request.json>`, which checks schema, content/multilingual rules, flow-reference names, actor/environment binding, and `requestId` journal no-replay recovery, but previously had no content-bound identity preflight or verdict receipt contract.

Putting `"create_new"` in a local build plan or omitting identity preflight from `dataset flow|process create` must **never** satisfy identity admission when a new Product/Waste Flow or Process has material overlap with existing candidates (`manual_review`).

## 2. Scope & Boundaries

- **In scope**:
  - New owner drafts for **Product Flow**, **Waste Flow**, and **Process** (`dataset flow create` and `dataset process create`).
  - **Elementary Flow is explicitly excluded** from new-identity verdict admission (fail-closed `IDENTITY_ADMISSION_TYPE_EXCLUDED` rejection if an Elementary Flow attempts verdict-backed preflight, verdict issuance, or creation).
  - Strictly orthogonal to purpose/evidence admission (`database#728`): identity admission answers _"should this new identity be created rather than reusing an existing exact identity?"_; purpose admission answers _"why was this candidate authored and what evidence backs it?"_. Neither substitutes for the other.
  - Strictly orthogonal to `save` (editing an existing draft version) and `delete`, and introduces **no alternate write path, database bypass, or publication shortcut**.
  - **Batch scope boundary**: `dataset batch-apply` does not support content-bound identity verdict admission; manifest root objects, operations, and nested `extraData` carrying `identityPreflight`, `identityVerdict`, `allowPreauthorizedAgentProfile`, `requireIdentityVerdict`, `create_new`, `skipIdentityCheck`, or `admission` fail closed with `CAPABILITY_UNSUPPORTED`. Verdict-governed new drafts must use single-dataset `dataset flow|process create`.
- **Out of scope**:
  - Scientific adjudication of specific datasets, platform UI (`platform#431`), or Foundry-internal task orchestration.

## 3. Implemented CLI 0.2.0+ Command & Artifact Architecture

### 3.1 Step 1 — Read-only `dataset flow|process identity-preflight`

```bash
tiangong-lca dataset <flow|process> identity-preflight --input <preflight-request.json> [--output <preflight.json>] --json
```

- **Strictly read-only** (mutates nothing, creates no journal).
- Accepts:
  - `target`: canonical `flowDataSet` (`Product flow` or `Waste flow`; `Elementary flow` fails closed with `IDENTITY_ADMISSION_TYPE_EXCLUDED`) or canonical `processDataSet` with exact `common:UUID` and `common:dataSetVersion`.
  - `expectedActor`, `expectedEnvironment`: exact actor UUID and bare `https:` (or loopback `http:`) project origin.
  - `candidates`: bounded candidate set with exact `(id, version, stateCode, summary)` and `contentDigest` or canonical `content`. Duplicate `(id, version)` pairs fail closed; candidates are canonically sorted by `(id, version)`.
  - `searchCoverage`: explicit bounded coverage descriptor (`scope`, `queries`, `returned`, `total`, `truncated`, `candidateBudget`, `sufficientForAdmission`, `unsearchedNote`). Partial catalogue searches are **always disclosed** (`completeCatalogueSearched: false`, `globalAbsenceProven: false`).
  - `issuedAt` (optional, default now, never future) and `expiresAt` or `freshnessWindowSeconds` (default `3600`, max `86400`).
- Emits deterministic `tiangong-lca.identity-preflight.v1` artifact containing:
  - `preflightDigest` (canonical SHA-256 over the immutable preflight payload including canonical `candidates[]` and `searchCoverage`).
  - `candidateSetDigest` (canonical SHA-256 over sorted `candidates[]`).
  - `decisionStatus`:
    - `insufficient_search`: `searchCoverage.sufficientForAdmission === false` (CLI fails closed with exit `1` and `IDENTITY_SEARCH_INSUFFICIENT`, while still writing `--output` when requested).
    - `manual_review`: one or more candidates exist, OR `searchCoverage.truncated === true`.
    - `clear_in_checked_scope`: zero candidates AND `truncated === false` AND `sufficientForAdmission === true` (still carries `completeCatalogueSearched: false`, `globalAbsenceProven: false`, and `checkedInputsOnly: true`).

### 3.2 Step 2 — Content-Bound Verdict Artifact (`tiangong-lca.identity-verdict.v1`)

Created/verified locally via:

```bash
tiangong-lca dataset <flow|process> identity-verdict --input <verdict-request.json> [--output <verdict-receipt.json>] --json
```

- **Strictly read-only** (produces a deterministic content-bound verdict receipt with `verdictDigest`).
- Re-verifies the embedded `preflight` (including full canonical `candidates[]`, `candidateSetDigest`, `preflightDigest`, `decisionStatus`, and `[issuedAt, expiresAt]` freshness window) so verdicts are self-verifying even when supplied standalone.
- Fails closed on insufficient search coverage (`IDENTITY_SEARCH_INSUFFICIENT`).
- **Required fields**:
  - `schemaVersion`: `'tiangong-lca.identity-verdict.v1'`
  - `preflight`: exact self-verifying preflight binding (including canonical `candidates[]`, `candidateSetDigest`, `preflightDigest`, `searchCoverage`, `issuedAt`, `expiresAt`).
  - `decision`: `'distinct'` | `'reuse'`.
    - When `decision === 'reuse'`: MUST supply `reusedTarget: { id, version, contentDigest }` matching an exact candidate from `preflight.candidates[]` whose disposition is `'reuse'`. `reuse` **never** authorizes `create` (`authorizesCreate: false`); create-time admission fails closed with `IDENTITY_VERDICT_REUSE_REQUIRED` carrying `details.reusedTarget`.
    - When `decision === 'distinct'`: `reusedTarget` must be omitted/null, zero candidate dispositions may be `'reuse'`, and admission applies **only** to the exact `(targetId, targetVersion, targetContentDigest)` bound in `preflight`.
  - `reviewer`: explicit provenance record separating human reviewers from future pre-authorized Agent profiles:
    - `kind`: `'human'` (default required policy for `dataset flow|process create`) | `'preauthorized_agent'` (rejected by default with `IDENTITY_VERDICT_HUMAN_REQUIRED`; enabled ONLY on Product/Waste Flow — NEVER Process — when explicit `allowPreauthorizedAgentProfile: true` is declared alongside non-empty `agentId`, `authorizationRef`, and `hostContractPin`, and always disclosed as `provenanceDisclosure: 'preauthorized_agent_not_human'`).
    - `reviewerId` (non-empty string), `reviewedAt` (ISO-8601 UTC timestamp satisfying `preflight.issuedAt <= reviewedAt <= now <= preflight.expiresAt`).
  - `candidateDispositions[]`: **exhaustive 1-to-1 bijection** covering every candidate in `preflight.candidates[]`, each carrying `{ id, version, disposition: 'distinct' | 'reuse', reason: '<non-empty rationale>', evidenceRefs?: string[] }`.
  - `partialSearchAcknowledgment`: required non-empty acknowledgment disclosing partial-search bounds.

### 3.3 Step 3 — Enforcement in `dataset flow|process create`

`executeDatasetWrite` (`src/application/dataset-write.ts`) accepts optional `identityPreflight`, `identityVerdict`, and `allowPreauthorizedAgentProfile` on `dataset flow|process create` requests (plus `--require-identity-verdict` on CLI), and rejects unsupported client-side shortcuts such as `create_new`, `skipIdentityCheck`, or `admission` with `REQUEST_FIELD_UNSUPPORTED`:

1. **Pre-I/O structural & scope guards**:
   - Non-flow/process or non-create requests reject verdict fields (`REQUEST_FIELD_UNSUPPORTED`) and `--require-identity-verdict` (`CAPABILITY_UNSUPPORTED`).
   - Elementary Flow rejects verdict-backed admission with `IDENTITY_ADMISSION_TYPE_EXCLUDED` before network calls.
2. **Pre-dispatch & `--dry-run` verification**:
   - Unreviewed `manual_review` preflight or missing verdict under `--require-identity-verdict` -> `IDENTITY_VERDICT_REQUIRED`.
   - `decision === 'reuse'` -> `IDENTITY_VERDICT_REUSE_REQUIRED` (returning exact `details.reusedTarget`; zero write).
   - Target content drift -> `IDENTITY_VERDICT_TARGET_DRIFT`.
   - Target id/version drift -> `IDENTITY_VERDICT_IDENTITY_DRIFT`.
   - Dataset type / flowType drift -> `IDENTITY_VERDICT_TYPE_DRIFT`.
   - Candidate set / preflight drift -> `IDENTITY_VERDICT_CANDIDATE_DRIFT`.
   - Actor / environment drift -> `IDENTITY_VERDICT_CONTEXT_DRIFT`.
   - Outside `[issuedAt, expiresAt]` or `reviewedAt` outside `[issuedAt, now]` (rechecked after asynchronous qualification and immediately before dispatch) -> `IDENTITY_VERDICT_EXPIRED`.
   - Tampered digests -> `IDENTITY_PREFLIGHT_DIGEST_MISMATCH` / `IDENTITY_VERDICT_DIGEST_MISMATCH`.
   - Insufficient search -> `IDENTITY_SEARCH_INSUFFICIENT`.
   - Missing human provenance -> `IDENTITY_VERDICT_HUMAN_REQUIRED`.
3. **Inspectable admission output & original-attempt recovery**:
   - Both `--dry-run` and real `create` attach `data.identityAdmission` with exact digests, provenance disclosure, `partialSearchDisclosed: true`, `globalAbsenceProven: false`, and `checkedInputsOnly: true`, and surface reviewer provenance, exact `reusedTarget` on reuse blocks, and bounded-search disclosure in both JSON and human-readable output.
   - `identityPreflight`, `identityVerdict`, `allowPreauthorizedAgentProfile`, and `requireIdentityVerdict` are folded into the mutation journal `binding` hash, and the verified `identityAdmission` summary is persisted with mutation evidence so original-attempt recovery restores admission evidence on both `original_result_returned` and `write_outcome_unknown` without re-evaluating freshness or replaying a second create.

## 4. Compatibility & Non-Breaking Guarantees

- Existing `dataset flow|process create` callers that do not pass `identityPreflight` / `identityVerdict` / `--require-identity-verdict` keep backward-compatible behavior while `create_new` shortcuts are always rejected.
- No new database tables, RPCs, or runtime dependencies are added.
- Verified with full synthetic test coverage (`test/identity-verdict.test.ts`) requiring zero production data or credentials.
