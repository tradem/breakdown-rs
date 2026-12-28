# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool model-value`` — rank provider models by metered cost.

Reads the local pi model catalog (``~/.pi/agent/models-store.json``) and ranks
each provider's chat models by what one reference session costs, so the
"which model is the best value this billing period?" question is a command
instead of a manual spreadsheet.

What it *can* compute (the catalog carries it):
  - list prices per 1M tokens (input / output / cache-read),
  - the long-prompt tier cliffs (``cost.tiers[].inputTokensAbove``),
  - context window / max output tokens, input modalities,
  - which entries are free (``input == output == 0``),
  - how old the local snapshot is (``checkedAt``),
  - which entries are classifiers, not chat models (``type == "classifier"``).

What it deliberately does not model (it cannot): capability/quality, your
remaining subscription quota or energy budget, whether a ``$0`` model is
claimable for your account, and repo-measured behaviour such as how eagerly a
model reaches for the knowledge graph. The ``model-value`` pi skill carries
that layer; this command is its mechanical half.

Modes:
  devtool model-value                  human-readable ranking (default)
  devtool model-value --json           machine-readable rows
  devtool model-value --provider neuralwatt --top 5

Exit codes: 0 ok; 2 catalog missing/unreadable or with invalid prices;
64 usage error.
"""

from __future__ import annotations

import datetime
import json
import os
import sys
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any, Mapping, Sequence

DEFAULT_PROVIDERS = ("opencode-go", "neuralwatt")
DEFAULT_STORE = "~/.pi/agent/models-store.json"
DEFAULT_TOP = 12
DEFAULT_INPUT_TOKENS = 200_000
DEFAULT_OUTPUT_TOKENS = 20_000
DEFAULT_CACHED_FRACTION = 0.5
DEFAULT_MAX_AGE_DAYS = 10.0

USAGE = """Usage: devtool model-value [OPTIONS]

Rank provider models by what one reference session costs, from the local pi
model catalog.

Options
  --provider LIST      comma-separated providers (default: opencode-go,neuralwatt)
  --all-providers      rank every provider present in the catalog
  --top N              rows per provider (default: 12; 0 = all)
  --session IN:OUT     reference session tokens (default: 200000:20000)
  --cached-fraction F  share of the prompt billed at cache-read (default: 0.5)
  --include-classifiers  also list classifier/routing models (not chat)
  --max-age-days N     warn when the catalog snapshot is older (default: 10)
  --store PATH         catalog path override
  --json               emit rows as JSON
  --help               this text

Env
  PI_MODELS_STORE   catalog path override (default: ~/.pi/agent/models-store.json)

The printed price is the list price per 1M tokens — the metric the catalog
exposes, and for a flat-rate plan the proxy for how fast a model consumes the
monthly allowance. See the `model-value` skill for the judgement layer
(capability, quota, free-tier eligibility, graph discipline).

Exit codes: 0 ok; 2 catalog missing/unreadable or carrying invalid prices;
64 usage error.
"""


class CatalogError(Exception):
    """The catalog is readable JSON but a model's price data is unusable."""


@dataclass(frozen=True)
class ModelRow:
    model_id: str
    name: str
    kind: str
    modalities: tuple[str, ...]
    price_in: float
    price_out: float
    price_cache_read: float
    eff_in: float
    eff_out: float
    eff_cache_read: float
    tier_applied: bool
    context_window: int
    max_tokens: int
    session_cost: float
    free: bool
    notes: tuple[str, ...] = field(default_factory=tuple)


def _checked_at(block: Mapping[str, Any]) -> float | None:
    """The block's ``checkedAt`` (ms epoch) as seconds, or None when unusable."""
    raw = block.get("checkedAt")
    if isinstance(raw, bool) or not isinstance(raw, (int, float)):
        return None
    return float(raw) / 1000.0


def _fmt_price(value: float) -> str:
    if value == 0:
        return "0"
    text = f"{value:.4f}".rstrip("0").rstrip(".")
    return text or "0"


def _fmt_k(value: int) -> str:
    if value <= 0:
        return "-"
    if value >= 1_000_000:
        return f"{value / 1_000_000:.2f}M"
    return f"{value // 1000}k"


def _fmt_cost(value: float) -> str:
    return f"${value:.3f}"


_ABSENT = object()


def _price(model_id: str, cost: Mapping[str, Any], key: str) -> float | None:
    """A numeric price from a catalog entry, or None when the key is absent.

    Three cases are kept apart on purpose: an explicit numeric zero is a valid
    price (free tier, free cache read); an *absent* key returns None so the
    caller can apply its documented fallback; and a *present* null or
    non-numeric value is invalid data — treating null as zero would silently
    rank an unpriced model as free, and ``float()`` on a string would exit 1
    with a traceback.
    """
    if not isinstance(cost, Mapping):
        raise CatalogError(f"model {model_id!r} has no cost object")
    raw = cost.get(key, _ABSENT)
    if raw is _ABSENT:
        return None
    if raw is None:
        raise CatalogError(f"model {model_id!r} cost.{key} is null")
    if isinstance(raw, bool) or not isinstance(raw, (int, float)):
        raise CatalogError(f"model {model_id!r} cost.{key} is non-numeric: {raw!r}")
    return float(raw)


def _required_price(model_id: str, cost: Mapping[str, Any], key: str) -> float:
    value = _price(model_id, cost, key)
    if value is None:
        raise CatalogError(f"model {model_id!r} has no cost.{key}")
    return value


def _optional_price(
    model_id: str, cost: Mapping[str, Any], key: str, fallback: float
) -> float:
    value = _price(model_id, cost, key)
    return fallback if value is None else value


def _effective_prices(
    cost: Mapping[str, Any], prompt_tokens: int, model_id: str
) -> tuple[float, float, float, bool]:
    """(input, output, cache_read, tier_applied) for a prompt of that size."""
    price_in = _required_price(model_id, cost, "input")
    price_out = _required_price(model_id, cost, "output")
    price_cache = _optional_price(model_id, cost, "cacheRead", 0.0)
    # Validate every tier up front, not only the ones this prompt reaches: an
    # invalid tier price is invalid catalog data whatever the session size.
    tiers: list[tuple[float, float, float, float]] = []
    for tier in cost.get("tiers") or []:
        if not isinstance(tier, Mapping):
            raise CatalogError(f"model {model_id!r} has a non-object cost.tiers entry")
        tiers.append(
            (
                _optional_price(model_id, tier, "inputTokensAbove", 0.0),
                _optional_price(model_id, tier, "input", price_in),
                _optional_price(model_id, tier, "output", price_out),
                _optional_price(model_id, tier, "cacheRead", price_cache),
            )
        )
    tier_applied = False
    for above, tier_in, tier_out, tier_cache in sorted(tiers):
        if prompt_tokens > above:
            price_in, price_out, price_cache = tier_in, tier_out, tier_cache
            tier_applied = True
    return price_in, price_out, price_cache, tier_applied


def session_cost(
    cost: Mapping[str, Any],
    prompt_tokens: int,
    output_tokens: int,
    cached_fraction: float,
    model_id: str,
) -> tuple[float, tuple[float, float, float], bool]:
    """Cost of one reference session plus the effective per-1M prices."""
    price_in, price_out, price_cache, tier_applied = _effective_prices(
        cost, prompt_tokens, model_id
    )
    cached = prompt_tokens * cached_fraction
    fresh = prompt_tokens - cached
    total = (
        fresh * price_in + cached * price_cache + output_tokens * price_out
    ) / 1_000_000
    return total, (price_in, price_out, price_cache), tier_applied


def build_rows(
    models: Sequence[Mapping[str, Any]],
    prompt_tokens: int,
    output_tokens: int,
    cached_fraction: float,
    include_classifiers: bool = False,
) -> tuple[list[ModelRow], list[ModelRow]]:
    """Split a provider's models into chat rows and classifier rows."""
    chat: list[ModelRow] = []
    classifiers: list[ModelRow] = []
    for model in models:
        model_id = str(model.get("id") or "?")
        cost = model.get("cost") or {}
        kind = str(model.get("type") or "chat")
        total, (eff_in, eff_out, eff_cache), tier_applied = session_cost(
            cost, prompt_tokens, output_tokens, cached_fraction, model_id
        )
        price_in = _required_price(model_id, cost, "input")
        price_out = _required_price(model_id, cost, "output")
        free = price_in == 0.0 and price_out == 0.0
        notes: list[str] = []
        if tier_applied:
            notes.append("tier")
        if free:
            notes.append("free")
        if "contributor" in model_id:
            notes.append("contributor-tier")
        row = ModelRow(
            model_id=model_id,
            name=str(model.get("name") or model_id),
            kind=kind,
            modalities=tuple(model.get("input") or ()),
            price_in=price_in,
            price_out=price_out,
            price_cache_read=_optional_price(model_id, cost, "cacheRead", 0.0),
            eff_in=eff_in,
            eff_out=eff_out,
            eff_cache_read=eff_cache,
            tier_applied=tier_applied,
            context_window=int(model.get("contextWindow") or 0),
            max_tokens=int(model.get("maxTokens") or 0),
            session_cost=total,
            free=free,
            notes=tuple(notes),
        )
        if kind == "classifier":
            classifiers.append(row)
            if include_classifiers:
                # Opt-in: classifiers price output at zero, so they rank at the
                # top of a chat ordering by construction — surfaced for
                # completeness, never silently mixed into the default table.
                chat.append(replace(row, notes=row.notes + ("classifier",)))
        else:
            chat.append(row)
    chat.sort(key=lambda r: (r.session_cost, r.model_id))
    classifiers.sort(key=lambda r: (r.session_cost, r.model_id))
    return chat, classifiers


class ModelValueRunner:
    def __init__(self, repo_root: Path) -> None:
        self.repo_root = repo_root
        self.env = dict(os.environ)
        self.providers: tuple[str, ...] = DEFAULT_PROVIDERS
        self.all_providers = False
        self.top = DEFAULT_TOP
        self.prompt_tokens = DEFAULT_INPUT_TOKENS
        self.output_tokens = DEFAULT_OUTPUT_TOKENS
        self.cached_fraction = DEFAULT_CACHED_FRACTION
        self.include_classifiers = False
        self.max_age_days = DEFAULT_MAX_AGE_DAYS
        self.store_override: str | None = None
        self.as_json = False

    # -- argument handling -------------------------------------------------
    def _parse_args(self, args: Sequence[str]) -> int | None:
        index = 0
        while index < len(args):
            arg = args[index]
            if arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            if arg == "--all-providers":
                self.all_providers = True
            elif arg == "--include-classifiers":
                self.include_classifiers = True
            elif arg == "--json":
                self.as_json = True
            elif arg == "--provider" and index + 1 < len(args):
                index += 1
                self.providers = tuple(
                    part.strip() for part in args[index].split(",") if part.strip()
                )
            elif arg == "--top" and index + 1 < len(args):
                index += 1
                self.top = self._int_arg(args[index], "--top", minimum=0)
            elif arg == "--session" and index + 1 < len(args):
                index += 1
                self.prompt_tokens, self.output_tokens = self._session_arg(args[index])
            elif arg == "--cached-fraction" and index + 1 < len(args):
                index += 1
                self.cached_fraction = self._float_arg(
                    args[index], "--cached-fraction", 0.0, 1.0
                )
            elif arg == "--max-age-days" and index + 1 < len(args):
                index += 1
                self.max_age_days = self._float_arg(args[index], "--max-age-days", 0.0, 3650.0)
            elif arg == "--store" and index + 1 < len(args):
                index += 1
                self.store_override = args[index]
            else:
                print(f"model-value: unknown argument: {arg}", file=sys.stderr)
                print("Try --help.", file=sys.stderr)
                return 64
            index += 1
        return None

    def _int_arg(self, raw: str, flag: str, minimum: int) -> int:
        try:
            value = int(raw)
        except ValueError:
            print(f"model-value: {flag} expects an integer, got {raw!r}", file=sys.stderr)
            raise SystemExit(64) from None
        if value < minimum:
            print(f"model-value: {flag} must be >= {minimum}", file=sys.stderr)
            raise SystemExit(64)
        return value

    def _float_arg(self, raw: str, flag: str, low: float, high: float) -> float:
        try:
            value = float(raw)
        except ValueError:
            print(f"model-value: {flag} expects a number, got {raw!r}", file=sys.stderr)
            raise SystemExit(64) from None
        if not low <= value <= high:
            print(f"model-value: {flag} must be within {low}..{high}", file=sys.stderr)
            raise SystemExit(64)
        return value

    def _session_arg(self, raw: str) -> tuple[int, int]:
        parts = raw.split(":")
        if len(parts) != 2:
            print(
                f"model-value: --session expects IN:OUT (e.g. 200000:20000), got {raw!r}",
                file=sys.stderr,
            )
            raise SystemExit(64)
        try:
            prompt, output = int(parts[0]), int(parts[1])
        except ValueError:
            print(f"model-value: --session expects integers, got {raw!r}", file=sys.stderr)
            raise SystemExit(64) from None
        if prompt <= 0 or output <= 0:
            print("model-value: --session values must be positive", file=sys.stderr)
            raise SystemExit(64)
        return prompt, output

    # -- catalog -----------------------------------------------------------
    def _store_path(self) -> Path:
        raw = (
            self.store_override
            or self.env.get("PI_MODELS_STORE")
            or DEFAULT_STORE
        )
        return Path(raw).expanduser()

    def _load_store(self, path: Path) -> dict[str, Any] | None:
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as error:
            print(f"model-value: cannot read catalog {path}: {error}", file=sys.stderr)
            return None
        if not isinstance(data, dict):
            print(f"model-value: catalog {path} is not a JSON object", file=sys.stderr)
            return None
        return data

    # -- rendering ---------------------------------------------------------
    def _print_provider(
        self,
        provider: str,
        checked_at: float | None,
        chat: Sequence[ModelRow],
        classifiers: Sequence[ModelRow],
    ) -> list[dict[str, Any]]:
        paid = [row for row in chat if not row.free]
        free = [row for row in chat if row.free]
        shown = paid if self.top == 0 else paid[: self.top]
        if self.as_json:
            return [self._row_json(provider, row) for row in shown + free]

        stamp = (
            datetime.datetime.fromtimestamp(checked_at, datetime.timezone.utc)
            .strftime("%Y-%m-%d %H:%M UTC")
            if checked_at
            else "unknown"
        )
        print(f"=== {provider}  ({len(chat)} chat models, snapshot {stamp})")
        print(
            f"    reference session: {self.prompt_tokens:,} prompt tokens "
            f"({self.cached_fraction:.0%} cache-read) + {self.output_tokens:,} output"
        )
        print(
            f"    {'session':>8}  {'in':>6} {'out':>6} {'cacheR':>7}  "
            f"{'ctx':>6} {'maxOut':>6}  {'mod':>4}  model"
        )
        for row in shown:
            modality = "+".join(row.modalities) if row.modalities else "-"
            suffix = f"  [{','.join(row.notes)}]" if row.notes else ""
            print(
                f"    {_fmt_cost(row.session_cost):>8}  "
                f"{_fmt_price(row.eff_in):>6} {_fmt_price(row.eff_out):>6} "
                f"{_fmt_price(row.eff_cache_read):>7}  "
                f"{_fmt_k(row.context_window):>6} {_fmt_k(row.max_tokens):>6}  "
                f"{modality:>4}  {row.model_id}{suffix}"
            )
        if self.top and len(paid) > len(shown):
            print(f"    … and {len(paid) - len(shown)} more (--top 0 lists all)")
        if free:
            print("    free ($0 input and output):")
            for row in free:
                print(
                    f"      - {row.model_id}  ({_fmt_k(row.context_window)} ctx, "
                    f"{'+'.join(row.modalities) or '-'})"
                )
        if classifiers and not self.include_classifiers:
            names = ", ".join(row.model_id for row in classifiers)
            print(f"    excluded classifiers (not chat): {names}")
        print()
        return [self._row_json(provider, row) for row in shown + free]

    def _row_json(self, provider: str, row: ModelRow) -> dict[str, Any]:
        return {
            "provider": provider,
            "model": row.model_id,
            "name": row.name,
            "kind": row.kind,
            "free": row.free,
            "session_cost_usd": round(row.session_cost, 6),
            "price_in": row.eff_in,
            "price_out": row.eff_out,
            "price_cache_read": row.eff_cache_read,
            "tier_applied": row.tier_applied,
            "context_window": row.context_window,
            "max_tokens": row.max_tokens,
            "input_modalities": list(row.modalities),
            "notes": list(row.notes),
        }

    def _warn_if_stale(self, age_days: float | None) -> None:
        """Stderr in every mode — JSON stdout must stay parseable."""
        if age_days is not None and age_days > self.max_age_days:
            print(
                f"⚠  catalog snapshot is {age_days:.1f} days old "
                f"(> {self.max_age_days:.0f}); run 'pi update --models' first",
                file=sys.stderr,
            )

    def _print_footer(self) -> None:
        print(
            "Not modelled here (price is not value) — see the `model-value` skill:\n"
            "  - capability / reasoning quality: the catalog carries no score\n"
            "  - your remaining quota or energy budget for the period\n"
            "  - whether a $0 model is actually claimable for your account\n"
            "  - repo-measured behaviour (e.g. graph-tool discipline per model)\n"
            "  - plan-tier overrides (contributor tiers, flex spot capacity)"
        )

    # -- entry point -------------------------------------------------------
    def run(self, args: Sequence[str]) -> int:
        try:
            early = self._parse_args(args)
        except SystemExit as exit_request:
            return int(exit_request.code or 0)
        if early is not None:
            return early

        store_path = self._store_path()
        store = self._load_store(store_path)
        if store is None:
            return 2

        if self.all_providers:
            providers = [key for key, value in store.items() if isinstance(value, dict)]
        else:
            providers = [p for p in self.providers]
        missing = [p for p in providers if not isinstance(store.get(p), dict)]
        if missing:
            known = ", ".join(k for k, v in store.items() if isinstance(v, dict))
            print(
                f"model-value: provider(s) not in catalog: {', '.join(missing)} "
                f"(known: {known})",
                file=sys.stderr,
            )
            return 2
        if not providers:
            print("model-value: no providers selected", file=sys.stderr)
            return 64

        # Build and validate every provider before printing anything, so an
        # unusable price exits 2 with a diagnostic instead of a half-printed
        # ranking.
        prepared: list[tuple[str, float | None, list[ModelRow], list[ModelRow]]] = []
        try:
            for provider in providers:
                block = store[provider]
                chat, classifiers = build_rows(
                    block.get("models") or [],
                    self.prompt_tokens,
                    self.output_tokens,
                    self.cached_fraction,
                    include_classifiers=self.include_classifiers,
                )
                prepared.append((provider, _checked_at(block), chat, classifiers))
        except CatalogError as error:
            print(
                f"model-value: invalid catalog {store_path}: {error}",
                file=sys.stderr,
            )
            return 2

        rows: list[dict[str, Any]] = []
        ages: list[float] = []
        snapshots: dict[str, str | None] = {}
        now = datetime.datetime.now(datetime.timezone.utc).timestamp()
        for provider, checked, chat, classifiers in prepared:
            if checked is not None:
                ages.append((now - checked) / 86400.0)
                snapshots[provider] = datetime.datetime.fromtimestamp(
                    checked, datetime.timezone.utc
                ).strftime("%Y-%m-%dT%H:%M:%SZ")
            else:
                snapshots[provider] = None
            rows.extend(self._print_provider(provider, checked, chat, classifiers))

        age_days = max(ages) if ages else None
        self._warn_if_stale(age_days)
        if self.as_json:
            print(
                json.dumps(
                    {
                        "catalog": str(store_path),
                        "max_age_days": self.max_age_days,
                        "snapshots": snapshots,
                        "rows": rows,
                    },
                    indent=2,
                )
            )
            return 0
        self._print_footer()
        return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    return ModelValueRunner(repo_root).run(args)
