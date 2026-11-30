<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# AI-Configuration — Screen Spec

## Purpose & Context
Configures the AI import: the extraction provider and model, an optional
separate Decision (scoring) provider, an optional separate **Vision
(page-image) provider** (issue #1014), the API key (stored server-side in the
Vault) and the prompt texts. Since issue #942 it also **reports the state of the
caller's own provider account** — is the key accepted, how much budget is left,
and which `(provider, model)` pairs are currently paused — so a user does not
have to spend an import cycle to find out that the provider cannot pay.

## Navigation
Pushed from Settings → "KI" → "KI-Konfiguration" (`settings-ai-config`). Back
returns to Settings (with an unsaved-draft confirmation, see Interactions).
Route parameters: none. The entry point is ALWAYS rendered (issue #809) and the
server decides the permission: a `403` renders the administrator narrative in
place (issue #816).

AUTHZ-GATE: every read this screen dispatches — the config discovery, the
provider/model catalogs and the provider-health read — is preceded by the
client-side mirror of the server's `has_active_credential_role` predicate
(`myCapabilitiesProvider`, `GET /v1/me/capabilities`). A RESOLVED denial
suppresses the dispatch entirely; an UNKNOWN answer (pending or failed) is never
a denial — the request proceeds and the server stays authoritative.

## Location & Context
N/A — the screen is not part of the planning hierarchy and is pushed without a
`PlanningLocation`, so the location strip stays hidden.

## Layout

```plantuml
@startsalt
{
  { <b>‹ KI-Konfiguration</b> }
  --
  {^ "Was diese Konfiguration steuert" }
  "Der KI-Import liest Ihr Skript …"
  --
  {^ "Anbieter-Status · Extraktion (eurouter)"
     "Der Anbieter nimmt Aufträge an."
     "Verbleibendes Budget: 12,50"
     "Pausierte Modelle"
     "mistral-large-3: pausiert bis 10:30"
  }
  --
  {^ "Anbieter-Status · Entscheidung (neuralwatt)"
     "Status unbekannt – keine Prüfung ohne Bezahlaufruf."
     "Verbleibendes Budget: unbekannt"
  }
  --
  {^ "Anbieter" | "eurouter  " [v] }
  {^ "Assistenz-Modell" | "mistral-large-3  " [v] }
  "Drehplan-Importe (PDF) senden Seitenbilder an dieses Modell …"
  {^ "Bildgenerierung (optional)" | "— keins —  " [v] }
  "Erzeugt Bilder (Figuren-Vorschläge). Wird für den Drehplan-Import nicht verwendet."
  --
  {^ "Vision-Modell (Seitenbilder)"
     "Drehplan-PDFs werden seitenweise als Bild gelesen …"
     {^ "Vision-Anbieter" | "— wie Assistent —  " [v] }
     "Kein Vision-Modell konfiguriert — der Assistent wird auch für Seitenbilder verwendet."
  }
  --
  {^ "Prompts"
     {SI
       ...
     }
  }
  --
  { "Verwerfen" | [ Speichern ] }
}
@endsalt
```

## Components & Semantics

| Element | M3 component | Semantics / meaning | Copy key |
|---|---|---|---|
| Provider-status card | Card (one per configured provider) | The caller's own account usability, remaining budget and the paused model pairs. Sits ABOVE the form: it answers "can my import run at all" before any editing. | `aiConfigProviderHealthTitle(role, provider)` |
| Card title | Text (title-small) | Names the role and the provider wire key — never the Dart enum spelling | `aiConfigProviderHealthTitle` |
| Account line | Text (body) | One of: usable / key rejected or quota exhausted / unknown / no key stored / no permission / read failed / checking | `aiConfigProviderHealth{Usable,NotUsable,Unknown,Unconfigured,Forbidden,Failed,Checking}` |
| Budget line | Text (body) | Three-valued and never a fabricated zero: a figure, "no limit configured", or "unknown" | `aiConfigProviderHealthBudget{Remaining,Unlimited,Unknown}` |
| Paused models | Text list | Only non-`closed` breaker rows; a granted half-open trial reads as "trial granted" (the grant is what the server published — the call may not have started yet), a scheduled probe names its time | `aiConfigProviderHealthHeldTitle`, `…HeldPair`, `…HeldPairNoEta`, `…Trial` |
| Retry | Outlined button | Re-reads the health route (only for a failed read; a denial has no retry — retrying cannot flip a role) | `commonRetry` |

## The Vision (page-image) slot (issue #1014)

A Drehplan (schedule PDF) import renders every page as an image and sends it to
a model. Without this slot that model is the ASSISTANT one — so a text-only
assistant failed on the first paid page with a generic provider error, and a
vision-capable assistant silently billed image rates for the 100+ text chunks of
a Drehbuch. The slot is the fourth configuration pair (provider + model + key +
ZDR attestation), additive: `vision_* = null` means "use the assistant pair",
byte-identical to a configuration written before the slot existed.

| Element | M3 component | Semantics / meaning | Copy key |
|---|---|---|---|
| Section title | Text (bold) | **Vision-Modell (Seitenbilder)** — says what the slot feeds (page images), not "vision" alone | `aiConfigVisionSectionTitle` |
| Section hint | Text (body-small) | Drehplan PDFs are read page by page as images; without a separate choice the assistant model reads them | `aiConfigVisionHint` |
| Vision provider | Dropdown | First entry **„— wie Assistent —“** (`null`) is the FALLBACK contract, not an absence. A pick that CHANGES the provider clears the drafted model and resets the ZDR draft to `false` (an attestation describes ONE account) | `aiConfigVisionProviderLabel`, `aiConfigVisionUseAssistant` |
| Missing-model hint | Text (body-small) | Rendered in the fallback state: *„Kein Vision-Modell konfiguriert — der Assistent wird auch für Seitenbilder verwendet.“* | `aiConfigVisionMissingHint` |
| Vision model | Dropdown | Fed by `GET /providers/{key}/vision-models` ONLY — never the assistant list, never the generation list (the #732 bug class). EMPTY catalog → greyed-out picker + honest hint; a stored model the catalog no longer lists stays visible so the next PATCH does not silently drop it | `aiConfigVisionModelLabel`, `aiConfigNoVisionModels` |
| Same-key toggle | Checkbox | Rendered only when the vision provider IS the extraction provider; reuses the extraction `vault_key_id`. Enabling it (or unchecking it on a stored SHARED binding) moves the effective account, so an attestation given for the previous one drops to `false` — nobody checked the new account's ZDR switch | `aiConfigVisionSameKey` |
| Vision key field | Masked TextField | Rendered for a distinct provider with no remembered credential; read at dispatch time only (D6) | `aiConfigVisionApiKeyLabel` |
| Remembered key | Text (body-small) | A retained `vision:` reference for a distinct provider — rendered as remembered, never as a value | `aiConfigVisionKeyRemembered` |
| ZDR attestation | Checkbox + hint | Separate from the extraction attestation because it is a DIFFERENT account. Copy states it lifts ONLY that provider's ZDR flag. Bound to the CREDENTIAL it describes: it governs only while the form still resolves that account, and a confirmed save retires the draft so another client's revocation reaches the switch | `aiConfigVisionZdrAttestedLabel`, `aiConfigVisionZdrAttestedHint` |
| Assistant capability marker | Text (body-small) in the menu item | `supports_vision` is a HINT on a model row — never a filter, never a disable (the server is authoritative) | `aiConfigModelNoVisionCaption` |
| Summary suffix | Text | `" · Vision: {model}"` (plus ` ({provider})` when the provider differs) so the active-configuration line cannot hide the page-image pair | `aiConfigVisionSuffix` |

### The generation picker is NOT the vision slot (issue #1014 A1)

`AiConfig.image_model` is the **diffusion generation** seam (#673) and is read by
no worker. Its label was „Bildmodell (optional)“, which reads as *the* image
model, and its summary suffix was `" · Bild: …"`. Both now say
**Bildgenerierung** and a hint states that it is not used for the Drehplan
import. The picker is deliberately NOT removed or hidden: the field is real and
#673 will consume it.

### Deviations from issue #1014, stated honestly

- **`vision_zdr_requires_attestation` is not on the wire.** #1013 shipped that
  predicate server-side only (`core::ai::ports`). The switch therefore renders
  whenever a vision provider is picked — exactly what the extraction ZDR switch
  does — and its copy says what the attestation can and cannot do. Mirroring the
  provider policy table client-side is forbidden (`AGENTS.md` §1/§5).
- **The vision attestation mirrors the extraction one's machinery** (review on
  #1014; it was originally declared deliberately simpler). A ZDR attestation
  describes a provider ACCOUNT, so the page-image slot now carries the same four
  pieces: the credential identity the draft was given for, an edit generation
  captured at dispatch, the deferred read-back confirmation and its retirement on
  a confirmed save. Without them a saved `true` outlived its save — another
  client's revocation stayed invisible and the next prompt-only save re-asserted
  a guarantee nobody made — and enabling „gleicher Schlüssel“ sent an attestation
  given for the split account `K2` with the extraction key `K1`. What stays
  simpler: the reopened "configuration state unknown" state persists the primary
  attestation only, so a vision draft that survives it is neutralised by its
  credential identity rather than retired by a settle (fail-closed either way).

## States

| State | What the user sees | Source |
|---|---|---|
| Checking | "Anbieter wird geprüft …" | `aiProviderHealthProvider` in `AsyncLoading` |
| Usable + budget | "Der Anbieter nimmt Aufträge an." + "Verbleibendes Budget: 12,50" | `probe_status: usable`, `budget.remaining: <n>` |
| Usable + no limit | … + "kein Limit hinterlegt" | `budget.remaining: null` |
| Usable + budget unknown | … + "unbekannt" | `budget: null` (the provider reports no budget read) |
| Quota exhausted / key rejected | "Der Anbieter lehnt den Schlüssel ab oder das Guthaben ist erschöpft …" + a measured `0` if the provider reported one | `probe_status: not_usable` |
| Unknown | "Status unbekannt – …" (no probe available, timeout, transport failure) with a stored key | `probe_status: unknown` **and** `credential_configured: true` |
| Unconfigured | "Für diesen Anbieter ist noch kein Schlüssel hinterlegt." | `credential_configured: false` **and** no measured verdict |
| Forbidden | "Keine Berechtigung für die Anbieter-Prüfung." on the error container, no retry | a resolved capability denial (#816) |
| Read failed | "Der Anbieter-Status konnte nicht gelesen werden." + Retry | transport failure / 5xx of the health route |
| Paused pair | "mistral-large-3: pausiert bis 10:30" | a non-`closed` row in `breakers` |
| Vision provider picked | The model picker (vision catalogue) + same-key toggle / key field + the ZDR switch | `selected_vision_provider != null` |
| Vision catalogue empty | Greyed-out model picker + *„Dieser Anbieter bietet keine Vision-Modelle.“* — never the assistant list | an empty 200 from the vision route |
| Vision catalogue pending / failed | Its own loading indicator / „Katalog konnte nicht geladen werden“ | `AsyncValue` of the vision route (never an empty picker) |
| Vision provider refused | The localized narrative from `ai-config.vision-provider-unsupported`, the section stays rendered | a 422 at save time (the server stays the authority) |

**A measured verdict outranks the credential state.** A local provider
(`ProbeCapability::LocalTags`, Ollama) is probed over its own endpoint and needs
no Vault binding, so the server answers a real `usable` together with
`credential_configured: false`. The card must then render the measurement
("Der Anbieter nimmt Aufträge an.") and never "kein Schlüssel hinterlegt", which
would hide a healthy account behind a credential fact that does not answer "can
my import run". The credential branch therefore only decides the two states that
have NO measurement (`unknown` vs `unconfigured`).

**A provider problem is never a backend problem.** An unreachable, unpaid or
paused provider must never render as "Backend noch nicht erreichbar": that claim
belongs to `aiConfigReachabilityProvider` (`GET /v1/health`) alone (issue #809,
#942 F5).

## Interactions
- Opening the screen dispatches the config discovery and — for every configured
  provider — one health read. The card is auto-disposed with the screen, so a
  revisit re-reads (the server caches its own answer for one minute, keyed by
  user + provider + Vault binding).
- Retry re-reads the health route only; it never re-dispatches a command.
- Saving a config re-reads discovery and therefore the health card of the new
  provider.
- Unsaved drafts block back navigation behind a discard confirmation.

## Input & Validation
The provider/model pickers and the masked key field are documented by the
implementing change; this spec only adds the read-only status card. The card has
no inputs.

## Accessibility & i18n
- Every string comes from the ARB catalog (German template + English catalog);
  the card never interpolates a backend `detail` — it renders per `probe_status`
  and per registered problem code (ADR-031).
- The paused-model list is plain text per row so a screen reader announces each
  pair separately.
- The provider wire key is shown verbatim (it is a stable identifier, not prose).

## Tests
- `test/features/ai_import/ai_config_screen_test.dart` → group "provider health
  + budget (issue #942 W4/W5)": usable + budget, no-limit, unknown budget,
  exhausted quota (and "never the backend-unreachable claim"), unconfigured,
  paused pair, denied rendering (no retry), the `#816` dispatch gate on the real
  provider, the unknown-capability dispatch, a failed read with Retry, and a
  distinct decision provider getting its own card.
- `test/features/ai_import/ai_config_screen_test.dart` → group "vision slot
  (issue #1014)": the fallback state and its consequence, the stored triple in
  the summary, the vision catalogue (and the #732 regression: never the assistant
  list), the empty catalogue, same-key reuse without a second credential, the
  client-side refusal for a distinct provider without a key, a distinct binding
  using its OWN credential, the fallback pick CLEARING the stored triple, an
  unchanged split binding surviving an unrelated edit, a shared stored binding
  ignored once the operator asks for a separate key, the ZDR dispatch + reset,
  the attested-account binding (same-key and provider changes), the draft
  retirement on a confirmed save and the deferred confirmation, the dirty flag,
  the `supports_vision` marker, the server refusal narrative and the first-run
  slot.
- Goldens: `ai_config_configured_{light,dark}_{android,macos}.png` include the
  status card and the vision section — captured in the German TEMPLATE locale
  (`AGENTS.md` §9), like every other golden of this screen. The preview-surface
  disclosure has its own: `ai_preview_vision_model_warning_dark.png`
  (`vision_model_warning_test.dart`).
