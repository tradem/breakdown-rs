<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: kimi-k3.1-pro-flex (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# ADR-045: Selective Bounded Model Checking of Pure Domain Logic with Kani

**Status**: Deferred  
**Status note**: Deferred by issue #1177 after the closed Kani pilot issues #1171–#1176; the selected domain defects are fixed directly and covered by deterministic and property tests.  
**Date**: 2026-12-28  
**Author**: Tobias Rademacher (@tradem); kimi-k3.1-pro-flex (neuralwatt)  
**Related**: ADR-001 (Hexagonal Architecture), ADR-002 (Event Sourcing and CQRS), ADR-014 (Testcontainers), ADR-017 (Architecture Testing), ADR-036 (Cross-Aggregate Uniqueness), ADR-042 (Projection Foreign Keys), ADR-044 (PostgreSQL Event Store)  
**Source change**: tracked in GitHub issue #1171  
**Writing standard**: ASD-STE100 Issue 9, Simplified Technical English  

---

## Context

### 1. Decision Goal

We want stronger evidence for selected domain rules.
Concrete examples and random input values do not examine the full input domain.
A formal method can examine all values in a declared input domain.
The method must give useful results without an excessive change to the development process.

This ADR compares Kani, Verus, and Aeneas.
It also defines their place in the existing test strategy.
The research date is 2026-12-28.

### 2. Existing Assurance Controls

The backend already has several test and analysis layers:

- deterministic unit tests and aggregate tests in `crates/core`;
- `proptest` property tests for value objects and domain events;
- five nightly `cargo-fuzz` targets for request deserialization;
- PostgreSQL integration tests with Testcontainers;
- API and OpenAPI contract tests;
- architecture tests and `ast-grep` rules;
- mutation tests in CI;
- Clippy rules that deny production `unsafe` code and common panic paths.

The existing controls examine different failure modes.
A new tool must add a new assurance property.
It must not duplicate an existing control without a clear benefit.

### 3. Architectural Fit

`crates/core` contains the domain model, commands, events, and aggregates.
Most domain decisions in this crate are synchronous functions without external I/O.
This structure gives a useful boundary for formal analysis.

`crates/infra` and `crates/api` contain PostgreSQL, Tokio, HTTP, projectors, and external services.
These components depend on database transactions, task scheduling, and external systems.
The three candidate tools do not give a simple proof for this complete runtime system.

The main verification target is therefore pure domain logic.
Database and runtime behavior remain targets for integration tests.

### 4. Main Quality Requirement

Production `unsafe` code is already denied at workspace level.
Verification of `unsafe` blocks is not the primary need.
The primary need is stronger evidence for domain invariants, state transitions, and arithmetic bounds.

The desired statement is:

> For every input in this documented domain, the selected function keeps this documented property.

The statement must include all preconditions and size bounds.
A bounded proof must not become a claim about unbounded inputs.

### 5. Research Method and Evidence Limit

The evaluation used official tool documentation, official repositories, and local project sources.
The research sources section lists all sources.

No local Kani execution or runtime measurement has occurred yet.
Compatibility and CI duration still require a pilot.
This ADR therefore selects a controlled pilot, not an immediate workspace-wide adoption.

---

## Decision

### 1. Select a Controlled Kani Pilot

We choose Kani for a time-limited pilot on pure domain logic.
Kani gives the best balance of proof value, source-code intrusion, and CI cost for the current backend.

The pilot must examine three areas:

1. arithmetic and configuration invariants in `AiImportBounds`;
2. ordering invariants in `LexicalSortKey`;
3. state and command invariants in `SceneShootAggregate`.

Kani will become a required pull request check only after the acceptance gates below pass.
If the pilot gives only trivial results or excessive maintenance cost, we will stop the adoption.

### 2. Keep the Verification Boundary Explicit

Kani must examine selected functions and public domain APIs.
It must not run as an unscoped check over the complete workspace.

The following components stay outside the Kani proof claim:

- PostgreSQL transactions and isolation;
- atomic uniqueness claims and event appends;
- projector order and dead-letter behavior;
- HTTP middleware and database-backed authorization;
- Tokio worker schedules and lease heartbeats;
- S3, Vault, LLM providers, and other network systems.

These components require integration tests with their real runtime dependencies.
A pure helper extracted from one of these components can have its own proof.
That proof does not verify the complete component.

### 3. Add a Separate Verification Crate

Create a non-published workspace crate at `backend/crates/verification`.
Put the proof harnesses in this crate.
Use the public API of `breakdown_core` as the verification interface.

This layout gives these benefits:

- production modules do not need proof annotations;
- normal runtime dependencies do not include Kani;
- the proof crate tests the same public API as other consumers;
- private domain fields do not become public only for verification;
- existing Clippy and panic rules remain unchanged.

Compile proof code only with `cfg(kani)`.
Register `cfg(kani)` with the workspace `unexpected_cfgs` lint configuration.
Use the existing `cfg(fuzzing)` entry as the configuration pattern.

### 4. Use Two CI Levels

Run fast and registered proof harnesses for relevant pull requests.
Run larger input bounds and longer command sequences in a nightly job.

Do not use `cargo kani --workspace` as the default command.
Select the verification package or individual harnesses instead.

Pin the Kani version and all installation inputs.
Change the Kani version only through a reviewed pull request.
Pin every third-party GitHub Action by its full commit SHA.

The official Kani GitHub Action is one installation option.
A pinned `cargo install --locked kani-verifier --version ...` followed by `cargo kani setup` is another option.
The pilot must select the option that gives a reproducible build on the project CI image.

Store verification logs and counterexamples as CI artifacts.
SARIF output is optional.
Use SARIF only if it improves the review process.

### 5. Define Every Proof Precisely

Every proof harness must include this information:

1. the domain property under verification;
2. the input domain and its preconditions;
3. every string, container, loop, and sequence bound;
4. every replaced external function and every external assumption;
5. the expected success and failure paths;
6. the CI level for the harness;
7. one intentional fault that the harness must detect.

Do not use external stubs in the initial pilot.
Do not depend on experimental loop contracts in the initial pilot.
This constraint keeps the initial trusted computing base small.

A successful proof must not contain an `UNDETERMINED` result.
Every `UNREACHABLE` assertion requires an explanation and a review.
A property that holds only because its code is unreachable is not accepted.

### 6. Apply These Pilot Acceptance Gates

The pilot passes only if all these conditions hold:

- Each pilot area proves at least one meaningful domain property.
- An intentional fault in each area produces a useful counterexample.
- The results contain no `UNDETERMINED` checks.
- The results contain no unexplained `UNREACHABLE` assertions.
- The harnesses document all bounds and assumptions.
- The CI installation is reproducible and fully pinned.
- Normal builds, Clippy, and existing tests keep their current behavior.
- Repeated CI runs have stable results and acceptable durations.
- The team can convert a counterexample into a unit or property regression test.

Ten minutes is the initial target for the pull request job.
This value is a pilot target, not a measured project fact.
The final limit must use measurements from the pilot.

Move expensive harnesses to the nightly job if they exceed the pull request budget.
Stop the adoption if only fast but trivial harnesses remain.

### 7. Keep All Existing Test Layers

Kani does not replace unit tests, property tests, fuzzing, integration tests, architecture tests, or mutation tests.
These methods answer different questions.

A Kani counterexample must become a concrete regression test when that test improves future diagnosis.
Existing property tests remain unless a proof covers the same complete input domain with acceptable cost.

### 8. Reconsider the Other Tools Only for New Requirements

Consider a focused Verus evaluation if a critical algorithm needs an unbounded functional correctness proof.
Consider Aeneas only if the project needs interactive mathematical proofs and has the necessary proof-assistant expertise.

Evaluate Loom or Shuttle separately if a small concurrency model needs systematic schedule exploration.
This ADR does not adopt either concurrency tool.

---

## Detailed Tool Comparison

### Comparison Matrix

| Criterion | Kani | Verus | Aeneas |
|---|---|---|---|
| Main method | Symbolic execution and bounded model checking through Rust MIR and CBMC | Deductive verification with specifications, proof code, and an SMT solver | Translation to pure functional models for interactive proof assistants |
| Main result | Assertions hold for all inputs in the declared harness domain | Annotated code satisfies its formal specification | A human proves properties of the translated model |
| Automatic panic and overflow checks | Yes, for reachable supported code | Yes, for code selected for verification | The model represents failures, but the desired property still needs a proof |
| Functional correctness | Assertions and proof harnesses | `requires`, `ensures`, invariants, and proof functions | Interactive theorems and proofs |
| Scalar input domains | All values of supported scalar types | All values covered by the specification | All values covered by the theorem |
| Strings and collections | Usually need an explicit size bound | Unbounded proofs are possible with invariants or induction | Unbounded proofs are possible with interactive proof work |
| Loops | Automatic or explicit unwinding, with a bound when necessary | Loop invariants and proof code | Translation followed by interactive reasoning |
| Production-source changes | Not required for the proposed public-API pilot | Specifications and proof code usually live beside the verified code | Rust source can stay unchanged, but generated and handwritten proof artifacts are necessary |
| External dependencies | Reachable code must be supported or replaced by a reviewed model | External functions need specifications or explicit assumptions | External definitions can need handwritten models in the proof assistant |
| `async` and `await` | Not supported | Not supported | No applicable general support for the backend runtime |
| Concurrent execution | Outside the current verification scope | Special mechanisms exist, but they do not directly prove our PostgreSQL and worker semantics | Not generally supported in the current safe-Rust subset |
| Local tooling | Cargo installer, Kani compiler, and CBMC components | Verus binaries, matching Rust toolchain, solver, and `cargo verus` | OCaml, opam, Charon, Aeneas, and a proof assistant |
| CI integration | Official GitHub Action or pinned command-line installation | Binary release and Cargo integration | Several pinned toolchains and generated proof artifacts |
| Expected team cost | Low to medium | Medium to high | High to very high |
| Fit for the first pilot | High | Low to medium | Low |
| Best later use | More bounded domain proofs | Unbounded proofs for small critical modules | Research-level mathematical assurance |

### Kani: Detailed Evaluation

Kani analyzes Rust programs with model checking.
It uses the Rust mid-level intermediate representation and the CBMC verification framework.
Kani can check safety properties and functional properties. [KANI-1]

A proof harness resembles a property test.
`kani::any()` creates a symbolic value.
`kani::assume()` restricts the input domain.
An assertion states the required property. [KANI-3] [KANI-8]

Kani can return a proof, a counterexample, or no conclusive result because of resource limits.
A proof applies only to the code and input domain that the harness describes.
A weak assertion gives a weak result.

#### Strengths for This Project

Kani can examine all values of supported scalar types without random sampling.
This behavior fits arithmetic limits, version checks, enum transitions, and command guards.
It also fits small state machines in aggregates.

Kani automatically checks several panic, overflow, indexing, and undefined-behavior conditions.
Custom assertions add domain-specific properties.
The harness can use the public API without changes to production functions.

The official documentation recommends starting with existing tests and property tests.
It also recommends small dependency graphs and functions without I/O.
Our pure domain modules match this guidance. [KANI-10]

Kani has a Cargo installation path and an official GitHub Action.
This support lowers the CI integration cost. [KANI-2] [KANI-6]

#### Limits and Risks

Unbounded types do not have a general `Arbitrary` implementation.
A bounded proof for a vector or string covers only the declared bound.
Kani explicitly documents that a bounded proof is incomplete for larger values. [KANI-8] [KANI-9]

Loop unwinding can require a manual bound.
Complex loops and large symbolic containers can increase solver time and memory use.
A successful CI job must therefore keep its bounds visible and reviewed. [KANI-3]

Kani does not support `await` expressions.
Concurrent features are outside its current scope.
It compiles concurrent code as sequential code with a warning, which is not a concurrency proof. [KANI-5]

Kani does not model general I/O as a verification target.
PostgreSQL, HTTP, and external services therefore stay outside the proof boundary. [KANI-10]

A successful result can be vacuous.
Over-constrained assumptions and unreachable assertions can exclude every useful execution.
Kani exposes `UNREACHABLE` and `UNDETERMINED` results for this reason. [KANI-7]

Kani supports many undefined-behavior checks, but not every Rust feature and every undefined-behavior class.
The proof report must therefore remain part of the review evidence. [KANI-4] [KANI-5]

#### Project Fit

Kani is the best first tool because it extends the existing property-test style.
It requires no specification language in the production source for the pilot.
Its limits match the proposed boundary around small pure functions.

### Verus: Detailed Evaluation

Verus verifies Rust code with formal specifications and computer-aided theorem proving.
It uses a pure mathematical language for specifications and an SMT solver such as Z3.
Verification is static and adds no runtime checks. [VERUS-1]

Functions can have `requires` preconditions and `ensures` postconditions.
Verus checks each function against its contract.
Callers must prove that they satisfy the precondition.
They can then use the postcondition. [VERUS-3]

Verus distinguishes executable code, specification code, and proof code.
Developers can write invariants, induction proofs, ghost values, and mathematical functions.
This model supports deeper functional proofs than a bounded harness.

#### Strengths for This Project

Verus can prove properties for unbounded collections and loops when the developer supplies suitable invariants.
This capability is relevant for a possible future proof of `LexicalSortKey` over every valid input length.
It is also relevant for an invariant over an arbitrary valid event sequence.

Verus has Cargo integration through `cargo verus`.
Normal Cargo builds can still compile annotated code.
The verified code and the proofs can therefore stay in one source tree. [VERUS-6]

For code selected for verification, Verus can guarantee memory safety, panic freedom, and conformance to the specification.
Resource exhaustion and general program termination are not guaranteed.
The specification itself remains a possible source of error. [VERUS-7]

#### Limits and Risks

Verus does not inspect code that has not opted into verification.
External functions can require `external_body`, `assume_specification`, or other assumptions.
These assumptions become part of the trusted computing base. [VERUS-7] [VERUS-8] [VERUS-9]

Our domain types use `uuid`, `jiff`, `serde`, `utoipa`, and procedural derives.
A Verus pilot would need to define the verification boundary around these dependencies.
The required specifications and assumptions are unknown until a separate spike examines them.

Async functions, async blocks, and `await` are not supported.
I/O is not supported as general verified Rust functionality.
Verus therefore does not remove the system boundary around `infra` and `api`. [VERUS-5]

Verus uses a matching Rust toolchain and standard-library specifications.
The installation includes a release binary and the required toolchain.
This dependency requires controlled updates and CI maintenance. [VERUS-10]

Specifications and proof code require new review expertise.
A weak specification can permit an unwanted implementation.
An excessive specification can also make the proof unstable or slow.

#### Project Fit

Verus is not the best first tool for the complete domain crate.
Its specification cost is too high for an initial assurance improvement.
It is a credible second step for a small critical algorithm that needs an unbounded proof.

### Aeneas: Detailed Evaluation

Aeneas translates safe Rust into pure functional models.
Charon first extracts Rust MIR into Low-Level Borrow Calculus.
Aeneas then translates this representation for a proof assistant. [AENEAS-2] [AENEAS-3] [AENEAS-4]

Lean is the main backend.
Coq, F*, and HOL4 backends also exist.
The developer states and proves properties in the selected proof assistant. [AENEAS-3]

#### Strengths for This Project

The functional model removes much of the direct borrow-checker complexity from the proof.
Interactive proof assistants support deep mathematical arguments.
They can express proofs that exceed the automation of Kani or Verus.

Aeneas can translate suitable pure domain functions without changing their Rust source.
This property is attractive for a small algorithm with a high assurance requirement.

#### Limits and Risks

Aeneas does not provide automatic correctness after translation.
The project must maintain generated models, external definitions, theorems, and proof scripts.
External dependencies can need handwritten models. [AENEAS-3]

The current safe-Rust subset has limitations.
The documentation lists restrictions for nested loops, mutable references in generic instantiation, unsafe code, and concurrency.
These restrictions can affect aggregate code and event processing. [AENEAS-2] [AENEAS-3]

The setup includes OCaml, opam, a pinned Charon repository, Aeneas, and the selected proof assistant.
The Lean backend also needs the matching Lean toolchain and Aeneas library.
This setup creates the highest CI and maintenance cost of the three candidates. [AENEAS-3]

Async runtime behavior, PostgreSQL transactions, and external services remain outside the translated pure model.
Aeneas therefore has the same system boundary as the other tools.

#### Project Fit

Aeneas offers more possible proof depth than the project currently needs.
The required proof-assistant expertise and toolchain maintenance are disproportionate to the expected benefit.
It is not an appropriate first or second step for the current test strategy.

### Selection Rationale

Kani is the preferred tool because it adds symbolic domain coverage with limited source intrusion.
Verus gives stronger unbounded proofs but needs a new specification and proof discipline.
Aeneas gives interactive proof depth but needs the largest specialist and tooling investment.

All three tools require an explicit boundary around pure domain code.
None of them verifies the complete event-sourced backend.
Tool choice therefore depends on proof cost and desired assurance, not on a claim of whole-system verification.

---

## Verification Targets and Test Integration

### Pilot A: `AiImportBounds`

The first pilot must examine arithmetic and configuration invariants:

- `worst_case_tokens()` equals the mathematical product of the two `u32` inputs;
- the token calculation does not overflow its `u64` result;
- `validate()` rejects zero concurrency values;
- `validate()` rejects a per-user limit above the global limit;
- successful validation implies the documented configuration invariants;
- retry and breaker calculations keep their specified behavior at domain boundaries.

The proof must define whether public fields can have every bit pattern or only values accepted by construction.
This distinction is important because `max_attempt_retries + 1` and saturating arithmetic have different overflow behavior.
A counterexample can expose a missing constructor invariant or an undocumented public-state assumption.

Most inputs are scalar values.
A full scalar input domain is therefore a realistic target.

### Pilot B: `LexicalSortKey`

The second pilot must examine ordering and result validity:

- `Ok(m)` implies `a < m` and `m < b`;
- every returned key passes `LexicalSortKey::new`;
- `a >= b` returns `NoRoom`;
- sufficient remaining capacity gives a successful result for `a < b`;
- result growth stays inside the documented bound.

The proof must include an existence condition.
A rule that examines only `Ok(m)` can hold if the implementation always returns an error.
Such a rule does not prove the intended midpoint behavior.

The initial proof must use a small documented string-length bound.
The existing `proptest` cases must keep their larger generated lengths.
The two methods then give complementary evidence.

### Pilot C: `SceneShootAggregate`

The third pilot must examine selected command and state invariants:

- a version conflict returns `VersionMismatch` and emits no event;
- a command with a terminal guard returns `TerminalState` in `Shot` and `Skipped` states;
- execution data freezes `planned_order`;
- a successful command emits the expected next version;
- a short valid command sequence preserves the documented state invariant.

The initial pilot must not claim a proof for arbitrary command histories.
Any sequence proof must state its maximum length.

The `(scene_id, shooting_day_id)` uniqueness rule remains outside this proof.
ADR-036 and ADR-044 enforce this rule through the write boundary and PostgreSQL.
Only a real database test can verify that complete mechanism.

### Place in the Test Pyramid

Formal verification is an additional assurance method at the base of the test strategy.
It is not a new top-level replacement for system tests.

```text
                    Few system-level tests
          API, end-to-end, corpus, and recovery tests
       PostgreSQL integration: event store, claims, projectors

             Component, contract, and architecture tests

       Unit tests + proptest + selected Kani pull-request proofs
       Fast checks for deterministic and pure domain logic

Separate scheduled analysis:

  Mutation tests   Nightly fuzzing   Kani with larger input bounds
```

### Responsibilities of Each Method

| Method | Primary responsibility |
|---|---|
| Unit tests | Document concrete expected behavior and prevent known regressions |
| `proptest` | Examine generated examples over large domains and shrink failing examples |
| Kani | Examine all symbolic values in a precisely declared harness domain |
| Fuzzing | Find robustness failures at unstructured external input boundaries |
| Integration tests | Verify interactions with PostgreSQL and the runtime environment |
| Architecture tests | Enforce module and dependency boundaries |
| Mutation tests | Measure whether tests detect implementation changes |
| Proof sensitivity checks | Measure whether proof harnesses detect intentional faults |

Kani results must not become a line-coverage percentage.
Proof coverage and test coverage are different measures.

### Proof Review Checklist

A reviewer must answer these questions for every new or changed harness:

1. Does the property express a real domain requirement?
2. Can the implementation reach both success and failure paths?
3. Do the assumptions exclude an important failure case?
4. Does every bound appear in the harness name or documentation?
5. Does the result depend on an external stub or axiom?
6. Can an intentional fault make the proof fail?
7. Is the CI duration appropriate for the assigned CI level?
8. Does the text avoid a whole-system verification claim?

---

## Consequences

### Positive

- Kani examines all symbolic values in each declared harness domain.
- Counterexamples give concrete inputs for failed properties.
- The proof process makes preconditions and domain invariants explicit.
- The separate crate leaves production source and normal Cargo builds unchanged.
- Existing property tests give a direct starting point for proof harnesses.
- Pull request proofs give fast feedback for small high-value domains.
- Nightly proofs permit larger bounds without delaying every pull request.
- The pilot has explicit stop conditions and avoids an irreversible tool commitment.

### Negative

- The project must maintain an additional compiler and verification toolchain.
- Solver duration and memory use can change with input bounds and implementation details.
- String and sequence proofs remain bounded in the initial adoption.
- Proof harnesses need maintenance when domain behavior changes.
- Incorrect assumptions can create a successful but meaningless proof.
- A green proof can create false confidence if its scope is not visible.
- Developers need new review skills for harnesses, bounds, and counterexamples.
- Version updates can change solver behavior and require proof adjustments.

---

## Alternatives Considered

1. **Adopt Kani without a pilot**: Rejected because compatibility, proof value, and CI duration are not measured yet.
2. **Adopt Verus now**: Deferred because specifications, external assumptions, and proof maintenance exceed the cost of a first bounded pilot.
3. **Adopt Aeneas now**: Deferred because interactive proofs and several toolchains are disproportionate to the current requirement.
4. **Verify the complete workspace with Kani**: Rejected because async, I/O, and concurrent runtime behavior are outside the useful proof boundary.
5. **Keep only the existing tests**: This remains the fallback if the pilot does not show sufficient additional value.
6. **Replace property tests with Kani**: Rejected because random generators cover large domains cheaply while bounded proofs give different evidence.
7. **Use Kani for PostgreSQL concurrency**: Rejected because real transaction interleavings require database integration tests.

---

## Notes

### Operational Impact

The Kani tools are development and CI dependencies.
They do not become runtime dependencies of the API container.
The production deployment topology does not change.

The first implementation must add a developer task for one selected harness and for the complete registered pull request set.
Local and CI execution must use the same pinned Kani version.

### Future Decision Triggers

Reopen the Verus decision if one of these conditions occurs:

- a bounded string or collection proof is not sufficient for a critical algorithm;
- a small pure module needs modular preconditions and postconditions;
- the team accepts long-term specification and proof maintenance.

Reopen the Aeneas decision only if interactive mathematical proof is a stated project requirement.
Start a separate concurrency-tool evaluation if a pure concurrency model becomes a high-risk component.

### Language Standard

This ADR uses ASD-STE100 Issue 9 conventions.
The prose uses short sentences, active voice, consistent terms, and explicit conditions.
Tool names, code identifiers, commands, and quoted result names keep their original spelling. [STE-1] [STE-2]

---

## Research Sources

All external sources were accessed on 2026-12-28.
Navigational pages and failed URLs are not listed as evidence.
The entries below contain every source used for a material claim in this ADR.

### Kani Sources

- **[KANI-1]** Kani Rust Verifier, “Getting started” and project status:  
  <https://model-checking.github.io/kani/>
- **[KANI-2]** Kani Rust Verifier, “Installation”:  
  <https://model-checking.github.io/kani/install-guide.html>
- **[KANI-3]** Kani Rust Verifier, “Attributes”: proof harnesses, unwinding, and related attributes:  
  <https://model-checking.github.io/kani/reference/attributes.html>
- **[KANI-4]** Kani Rust Verifier, “Limitations”:  
  <https://model-checking.github.io/kani/limitations.html>
- **[KANI-5]** Kani Rust Verifier, “Rust feature support”: async, concurrency, unsafe behavior, and unsupported features:  
  <https://model-checking.github.io/kani/rust-feature-support.html>
- **[KANI-6]** Kani Rust Verifier, “GitHub CI Action”:  
  <https://model-checking.github.io/kani/install-github-ci.html>
- **[KANI-7]** Kani Rust Verifier, “Verification results”: `SUCCESS`, `FAILURE`, `UNREACHABLE`, and `UNDETERMINED`:  
  <https://model-checking.github.io/kani/verification-results.html>
- **[KANI-8]** Kani Rust Verifier, “Arbitrary Trait”:  
  <https://model-checking.github.io/kani/reference/arbitrary.html>
- **[KANI-9]** Kani Rust Verifier, “Bounded Non-deterministic variables”: bounds and proof incompleteness:  
  <https://model-checking.github.io/kani/reference/bounded_arbitrary.html>
- **[KANI-10]** Kani Rust Verifier, “Where to start on real code”:  
  <https://model-checking.github.io/kani/tutorial-real-code.html>
- **[KANI-11]** Kani Rust Verifier, “Comparison with other tools”: fuzzing, property testing, model checking, and concurrency tools:  
  <https://model-checking.github.io/kani/tool-comparison.html>
- **[KANI-12]** Kani official repository and release history:  
  <https://github.com/model-checking/kani>  
  <https://github.com/model-checking/kani/releases>

### Verus Sources

- **[VERUS-1]** Verus, “Verus overview”:  
  <https://verus-lang.github.io/verus/guide/>
- **[VERUS-2]** Verus, “Getting started”:  
  <https://verus-lang.github.io/verus/guide/getting_started.html>
- **[VERUS-3]** Verus, “Preconditions, postconditions, assertions, and ghost code”:  
  <https://verus-lang.github.io/verus/guide/requires_ensures.html>
- **[VERUS-4]** Verus, “Getting started on the command line”:  
  <https://verus-lang.github.io/verus/guide/getting_started_cmd_line.html>
- **[VERUS-5]** Verus, “Supported and unsupported Rust features”:  
  <https://verus-lang.github.io/verus/guide/features.html>
- **[VERUS-6]** Verus, “Using Verus via Cargo”:  
  <https://verus-lang.github.io/verus/guide/cargo_verus.html>
- **[VERUS-7]** Verus, “What Verus guarantees”:  
  <https://verus-lang.github.io/verus/guide/verus-guarantees.html>
- **[VERUS-8]** Verus, “Assumptions and trusted components”:  
  <https://verus-lang.github.io/verus/guide/tcb.html>
- **[VERUS-9]** Verus, “Calling unverified code from verified code”:  
  <https://verus-lang.github.io/verus/guide/calling-unverified-from-verified.html>
- **[VERUS-10]** Verus, installation and matching Rust toolchain:  
  <https://github.com/verus-lang/verus/blob/main/INSTALL.md>
- **[VERUS-11]** Verus, project setup and development:  
  <https://verus-lang.github.io/verus/guide/projects.html>
- **[VERUS-12]** Verus official repository and release history:  
  <https://github.com/verus-lang/verus>  
  <https://github.com/verus-lang/verus/releases>

### Aeneas and Charon Sources

- **[AENEAS-1]** AeneasVerif project home:  
  <https://aeneasverif.github.io/>
- **[AENEAS-2]** Aeneas, “Introduction” and current limitations:  
  <https://aeneasverif.github.io/aeneas/>
- **[AENEAS-3]** Aeneas official repository: installation, Charon pin, usage, backends, limitations, and external models:  
  <https://github.com/AeneasVerif/aeneas>
- **[AENEAS-4]** Charon official repository: Rust compiler extraction and LLBC:  
  <https://github.com/AeneasVerif/charon>

### ASD-STE100 Sources

- **[STE-1]** ASD Simplified Technical English Maintenance Group, official ASD-STE100 home and Issue 9 identification:  
  <https://asd-ste100.org/>
- **[STE-2]** ASD Simplified Technical English Maintenance Group, official downloads and standard access:  
  <https://asd-ste100.org/STE_downloads.html>

### Local Project Sources

The local evaluation used these project files:

- `backend/AGENTS.md`: architecture, testing, lint, and CI rules;
- `backend/Cargo.toml`: workspace members, Rust version, and lint configuration;
- `backend/crates/core/Cargo.toml`: domain dependencies and `proptest`;
- `backend/crates/core/src/es.rs`: aggregate and command traits;
- `backend/crates/core/src/shared.rs`: `LexicalSortKey`;
- `backend/crates/core/tests/proptest.rs`: existing property generators and assertions;
- `backend/crates/core/src/ai/bounds.rs`: arithmetic and configuration candidates;
- `backend/crates/core/src/scene_shoot/aggregate.rs`: command and state candidates;
- `backend/crates/core/src/shooting_day/aggregate.rs`: event application and lifecycle candidates;
- `backend/crates/fuzz-targets/Cargo.toml`: fuzz-target definitions;
- `.github/workflows/fuzz-nightly.yml`: nightly fuzzing schedule and duration;
- `backend/docs/architecture/adrs/ADR-036-es-native-reservation-streams-cross-aggregate-uniqueness.md`;
- `backend/docs/architecture/adrs/ADR-042-projection-foreign-keys-follow-projector-ownership.md`;
- `backend/docs/architecture/adrs/ADR-044-postgresql-event-store-and-query-ports.md`.

The project-source review used the repository knowledge graph and direct source reads.
The graph generation matched the inspected worktree at the time of research.
No runtime verification result is claimed from this static review.
