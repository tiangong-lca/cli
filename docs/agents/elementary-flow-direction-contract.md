---
title: Elementary-Flow Role and Direction Conflict Contract
docType: contract
scope: repo
status: active
authoritative: true
owner: cli
language: en
whenToUse:
  - when running or consuming CLI elementary-flow role and direction conflict checks (`tiangong.cli.elementary-flow-direction.v1`)
  - when integrating CLI direction QA into Foundry curation gates or authoring Skills instructions
whenToUpdate:
  - when canonical elementary-flow direction rules, Worker observation alignment, scope manifest fields, or CLI report fields change
checkPaths:
  - docs/agents/elementary-flow-direction-contract.md
  - src/lib/validation/elementary-flow-direction-rules.ts
  - src/lib/validation/elementary-flow-direction-input.ts
  - src/lib/validation/elementary-flow-direction.ts
  - src/lib/dataset/validate.ts
  - src/commands/dataset.ts
  - test/elementary-flow-direction.test.ts
lastReviewedAt: 2026-12-29
lastReviewedCommit: c3f19dfb03f1a685fdbe3f816e6c516a70f490d2
lastReviewedNote: 'Initial CLI #307 contract defining canonical elementary-flow direction validation, Worker observation alignment, frozen scope manifests, and Foundry/Skills integration boundaries.'
related:
  - ../../AGENTS.md
  - ./existing-runtime-contract.md
  - ./exact-reference-intent-contract.md
  - ./repo-validation.md
  - ./repo-architecture.md
  - ../interfaces/datasets/processes.md
---

# Elementary-Flow Role and Direction Conflict Contract

This contract defines the reusable, offline, deterministic elementary-flow role and direction conflict validator exposed by `@tiangong-lca/cli` (`tiangong.cli.elementary-flow-direction.v1`).

## Ownership and adoption boundary

- **`tiangong-lca/cli`** owns the deterministic validator, canonical rule table (`tiangong.elementary-flow-direction-rules.v1`), versioned QA observation policy (`tiangong.worker-elementary-direction-qa-policy.v1`), and frozen report surface.
- **`tiangong-lca/foundry`** owns curation gate orchestration, scope snapshot assembly, evidence persistence, and authoring-gate enforcement.
- **`tiangong-lca/agent-skills`** owns authoring and remediation reading/invocation instructions for agents.
- **`tiangong-lca/worker`** retains its final single-direction-per-elementary-Flow-UUID constraint and `ambiguous_elementary_flow_direction_axis` diagnostic guard. No Worker numerical behavior changes are introduced by this validator.

Availability of this CLI validator does **not** prove end-to-end authoring protection. Caller adoption and gate enforcement in Foundry and Skills must be tracked and verified separately in their owning repositories.

## Canonical rule table and Worker alignment

### 1. Canonical environmental classification rules (`tiangong.elementary-flow-direction-rules.v1`)

Every exchange (candidate and background alike) is resolved strictly to its exact `(flowId, flowVersion)` document, Flow type (`modellingAndValidation.LCIMethod.typeOfDataSet`), complete canonical TIDAS elementary classification (`common:elementaryFlowCategorization.common:category` through at least compartment level `1`, e.g. `1.3` or `2.3`), and complete unique `Flow -> FlowProperty -> UnitGroup -> referenceUnit` chain:

- `1.1.*`..`1.4.*` (`Emissions` to air, water, soil, industrial soil): canonical role `emission`, expected direction `Output`.
- `2.1.*`..`2.4.*` (`Resources` from ground, water, air, biosphere): canonical role `resource_withdrawal`, expected direction `Input`.
- Root-only `1` or `2` without compartment level (`elementary_classification_incomplete_compartment`), `3` / `3.1` / `3.2` (`Land use`), and `4` (`Other elementary flows`): explicitly `unresolved`.
- Missing, malformed, non-contiguous level, non-hierarchical prefix, text-spoofed (`#text` disagreeing with `@catId`), conflicting multi-categorization (including distinct compartments such as air vs water AND incompatible level-2 subcompartments such as `1.1.1` fresh water vs `1.1.2` sea water; only identical paths or compatible parent/child refinements are allowed, picking the deepest compatible path deterministically), conflicting FlowProperty/UnitGroup documents, missing FlowProperty/UnitGroup chain documents, invalid reference `@type` or non-canonical UUID/`NN.NN.NNN` identities, invalid FlowProperty/UnitGroup internal IDs or reference factors (`collectFlowReferencePropertyIssues`, `collectUnitGroupContentIssues`, reference unit `meanValue = 1`), or unrecognized classifications: explicitly `unresolved`, never a pass.
- Active candidate elementary exchanges must carry a candidate-hash-bound `intendedRole` with a non-empty `sourceEvidenceRef` (missing bindings emit `missing_intended_role_binding`; duplicate bindings emit `duplicate_intended_role_binding`).
- `Product flow` and `Waste flow` are exempt from the global single-direction invariant (`directionAxisApplicable: false`), filtered by exact Flow revision before elementary UUID grouping (`mixed_flow_type_across_revisions` flags mixed types on the same UUID), and must remain distinct from elementary roles (`purchased_product_or_service` requires `Product flow` + `Input`; `co_product_or_reference_output` requires `Product flow` + `Output`).
- Name similarity, free-text category heuristics, LLM voting, author prose comments, and majority direction counts are **never** used to decide direction.

### 2. Worker observation alignment (`tiangong.worker-elementary-direction-qa-policy.v1`)

- **Direction axis grouping & Worker contract relationship**: Preserves `#307`'s Flow-UUID single-direction invariant across all exact Elementary Flow revisions (`flowVersion`), matching Worker's historical replay `unique_supported_direction_by_flow` while remaining compatible with Worker's newer `flow-version-direction-v1` release axis policy. Candidate-internal and cross-candidate conflicts are evaluated independently of background membership so background participation never downgrades candidate defects. Every exact `(processId, processVersion, exchangeInternalId, exchangePath, flowId, flowVersion, declaredDirection, amount)` locator is preserved, and integrated `validate` projects background conflicts under scope-qualified paths (`scope:background/<id>@<version><path>`) rather than blaming unrelated candidate exchanges.
- **Exact zero & allocation-attributed zero (`tidas-reference-allocation-v5` parity)**: Raw exact zero (`0`, `-0`, `0.0` from `resultingAmount ?? meanAmount ?? meanValue`) is classified as `excluded_exact_zero`, and nonzero exchanges whose closed, balanced (`100%` within `1e-5` tolerance), unique-target allocation vector over valid existing Product/Waste exchanges (strict decimal percentages only, rejecting non-decimal tokens such as `0x64` and rejecting Elementary or unresolved allocation targets) attributes `0%` to the unique quantitative reference (`@allocatedFraction: 0` or sparse zero for another existing Product/Waste co-product) are classified as `excluded_allocation_zero` while preserving original raw signed `amount` and `isNegativeAmount` separately from `attributedAmount: 0`. Reference exchanges retain effective factor `1.0`, single-element `referenceToReferenceFlow: ["1"]` arrays resolve normally, legacy scalar empty `allocation: {}` placeholders are treated as undeclared (`1.0`), process-wide legacy output shares require `100%` conservation across Output exchanges only, and single targetless `100%` allocations require a unique reference exchange and no mixed targeted allocations. Canonical elementary direction mismatches (`elementary_direction_mismatch`) are still enforced independently of zero or allocation-zero axis exclusion.
- **Unique non-blank string exchange internal IDs & valid nonzero quantitative reference**: Missing, blank, numeric, or duplicate `@dataSetInternalID` entries, non-string or missing `quantitativeReference` (`@type: "Reference flow(s)"`, string `"1"` or `["1"]`), zero or non-invertible quantitative reference pivot amounts (such as `0` or `1e-320`), missing/empty `exchanges` inventories, and mismatched `reviewedDecisions` Flow UUID/version bindings are rejected and never receive affirmative admission. Exact unpadded tokens are required for actor/owner UUIDs and canonical identities.
- **Strict canonical envelopes & nested visibility**: Candidate, background, Flow, FlowProperty, and UnitGroup envelopes are decoded once through a strict visibility-aware canonical unwrapper that rejects competing representations (including `rows`, `json_ordered`, `contact`, `source`, `lifecyclemodel`, `payload`), strips transport metadata keys before hashing, enforces exact non-whitespace-padded canonical UUID/version/`@type` tokens, enforces declared candidate/background/evidence visibility and nested `expectedSha256` assertions, and rejects malformed containers/exchanges while preserving raw exchange indices.
- **Finite nonzero**: All finite nonzero attributed values — including sub-epsilon magnitudes (such as `1e-30` or `-1e-30`) and negative values — are retained as `included_finite_nonzero` without silently discarding small values or inverting declared direction.
- **Malformed direction / non-finite amount**: Missing or non-exact `exchangeDirection` (`unsupported_exchange_direction`) and missing/non-finite calculation or malformed allocation amounts (`invalid_exchange_amount`) are reported separately from `ambiguous_elementary_flow_direction_axis`.
- **Intentional CO2 capture/uptake**: Physical capture/uptake is distinct from Flow representation and system boundary. Author comments claiming capture never prove admissibility and never authorize flipping `exchangeDirection` or negating amounts. Admission uses one positive predicate requiring a mapped `Resources from air` (`2.3.*`) Flow with `Input`, strictly positive finite attributed withdrawal, and a candidate-hash-bound `boundary_representation_confirmed` review carrying non-empty `reviewedBy` and `rationale`; wrong-direction Emission `Input` or Resource `Output` stays blocked as `elementary_direction_mismatch` even at zero/allocation-zero amount, and all other non-admitted combinations stay `unresolved_semantics`.

## CLI entrypoints

1. **Process QA validation (`dataset process validate`)**:

```bash
tiangong-lca dataset process validate \
  --input candidate-process.json \
  --reference-documents references.json \
  --elementary-directions \
  --elementary-direction-scope scope-manifest.json \
  --elementary-direction-bindings semantic-bindings.json \
  --output validation-report.json \
  --json
```

Attaches `elementary_flow_directions` directly on the supported Process validation report surface. Strictly offline: combining `--elementary-directions` with remote `references` in `--checks` is rejected with exit `2`. Candidate defects and background conflicts mark validation `failed` (exit `1`); unresolved semantics or missing/incomplete scope mark validation `incomplete` (exit `1`).

2. **Multi-candidate & scope verification (`dataset process check-elementary-directions`)**:

```bash
tiangong-lca dataset process check-elementary-directions \
  --input direction-check-request.json \
  --output direction-report.json \
  --json
```

Accepts `{ candidates, flowDocuments?, referenceDocuments?, scope?, expectedRuleVersion?, expectedWorkerContractVersion?, priorReport? }`. Strictly offline and read-only; never mutates payloads or performs remote saves.

## Frozen scope manifests and freshness

- **Editor scope (`scopeKind: "editor"`)**: Requires an explicit `actorUserId` UUID. Only `stateCode: 100` rows and `stateCode: 0` rows owned by that exact `actorUserId` are eligible. Foreign drafts (`stateCode: 0` with another or missing owner) and unsupported states fail with `scan_incompleteness`.
- **Public release scope (`scopeKind: "public_release"`)**: Only `stateCode: 100` rows are eligible. Any non-published draft fails with `scan_incompleteness`.
- **Manifest binding**: `scope.scanComplete: false`, mismatched `manifestSha256` / `expectedBaselineSha256`, per-entry `payloadSha256`/identity drift, stale candidate hashes (`expectedSha256` or `intendedRoles[].candidateSha256` / `reviewedDecisions[].candidateSha256`), rule/contract version drift, or omitted background scope cannot yield `status: "ready"`.
- **Report reuse and staleness**: Pass `priorReport` to verify freshness against current candidate hashes, declared `expectedSha256`, `intendedRoles`, `reviewedDecisions`, exact Flow/reference hashes and metadata status, rule/contract versions, selected scope manifest/baseline hashes, background `payloadSha256`, `scanComplete`, and `incompletenessReasons`. Active integrity assertion failures force `freshness.reusable: false`. Unchanged verified evidence reports `freshness.reusable: true` with stable `reportInputDigest` and `findingId` values across repeated runs; any drift emits `stale_direction_report`.
- **Publication reference closure stays separate**: `completeness.publicationReferenceClosure.checked` is always `false`. Passing direction QA never proves that exact referenced draft dependencies are published.

## Foundry integration contract

Foundry curation gates consuming this validator must:

1. Build an explicit frozen `editor` or `public_release` scope manifest from the active snapshot selection rather than defaulting to newest/public-only lookups or reading foreign drafts.
2. Supply exact referenced Flow (and available FlowProperty/UnitGroup) documents plus candidate-hash-bound `intendedRoles` and `reviewedDecisions`.
3. Enforce finding categories separately:
   - `candidate_semantic_defect` (and `candidates[].admissionStatus !== "admissible"`) blocks authoring admission of the affected candidate(s).
   - `background_conflict` blocks calculation/publication readiness without reclassifying unrelated ready candidates as defective and without waiving any existing write gate.
   - `unresolved_semantics` and `scan_incompleteness` block readiness until resolved or rescanned.
4. Re-run affected checks after materialization and cleanup, passing `priorReport` to detect stale evidence instead of copying ledgers across datasets.
5. Keep separate publication-reference-closure checks in release/publish gates.

## Skills reading and invocation requirements

Repository-owned Skills (`tiangong-lca/agent-skills`) instructing dataset authoring and QA must:

1. Require reading this contract before adjudicating elementary-flow direction findings or CO2 capture/uptake representations.
2. Invoke `tiangong-lca dataset process validate --elementary-directions ...` or `tiangong-lca dataset process check-elementary-directions ...` over frozen candidate, Flow, and scope inputs and inspect `findingId`, `category`, `code`, `candidates[].admissionStatus`, and `calculationReadiness`.
3. Prohibit agents from flipping `exchangeDirection`, negating signed amounts, fabricating a new Flow UUID, or substituting a different exact Flow version merely to silence a finding.
4. Direct agents to reuse an existing semantically suitable Flow where supported, or stop and record explicit review escalation whenever `unresolved_semantics` or `background_conflict` occurs.
