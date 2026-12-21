"""Build the offline CC Switch supplement from its schema.rs and a models.dev API snapshot."""

import hashlib
import json
import math
import re
import sys
from collections import defaultdict
from pathlib import Path


def schedule(cost):
    def rates(row):
        keys = {"input": "input", "output": "output", "cache_read": "cachedInput", "cache_write": "cacheWrite"}
        return {name: row[key] for key, name in keys.items() if key in row}

    base = rates(cost)
    if not {"input", "output"} <= base.keys():
        return None
    tiers = {}
    for row in cost.get("tiers", []):
        threshold = row.get("tier", {})
        if threshold.get("type") == "context":
            tiers[threshold["size"]] = base | rates(row)
    if not tiers and cost.get("context_over_200k"):
        tiers[200000] = base | rates(cost["context_over_200k"])
    if not all(isinstance(v, (float, int)) and math.isfinite(v) and v >= 0
               for row in [base, *tiers.values()] for v in row.values()):
        return None
    result = {"prices": base}
    if tiers:
        result["tiers"] = [{"above": n, **tiers[n]} for n in sorted(tiers)]
    return result


def build(schema, api, revision, previous=None):
    schedules, indices = [], {}

    def index(row):
        key = json.dumps(row, sort_keys=True)
        if key not in indices:
            indices[key] = len(schedules)
            schedules.append(row)
        return indices[key]

    # Keep existing numeric references stable across snapshot updates.
    if previous:
        for row in previous["schedules"]:
            index(row)
    defaults = {}
    seed = schema.split("let pricing_data = [", 1)[1].split("];", 1)[0]
    seed = re.sub(r"(?m)^\s*//.*$", "", seed)
    fields = r'\s*,\s*'.join([r'"([^"]+)"'] * 6)
    pattern = re.compile(r"\(\s*" + fields + r"\s*,?\s*\)")
    for model, _, fresh, output, read, write in pattern.findall(seed):
        defaults[model.lower()] = index(schedule(dict(input=float(fresh), output=float(output),
                                                      cache_read=float(read), cache_write=float(write))))
    if pattern.sub("", seed).replace(",", "").strip() or not defaults:
        raise ValueError("unrecognized CC Switch seed format")
    # CC Switch seeds the short-context price. xAI also publishes the long-context
    # price for this exact fast variant: https://docs.x.ai/developers/pricing
    grok_fast = schedules[defaults["grok-4.7-build-fast"]]
    defaults["grok-4.7-build-fast"] = index(dict(prices=grok_fast["prices"],
        tiers=[dict(above=200000, input=6, cachedInput=1.5, output=18)]))

    providers, candidates = {}, defaultdict(dict)
    for provider, data in sorted(json.loads(api).items()):
        entries = {}
        for name, model in sorted(data.get("models", {}).items()):
            modalities = model.get("modalities", {}).get("output", ["text"])
            if "text" not in modalities or not isinstance(model.get("cost"), dict):
                continue
            row = schedule(model["cost"])
            if row is None:
                continue
            key = name.lower()
            idx = index(row)
            entries[key] = idx
            candidates[key][provider] = idx
        if entries:
            providers[provider] = entries
    # Without a recorded route, use the publisher, a consensus rate or the
    # published OpenRouter listing. Keep conflicting reseller-only rates scoped.
    publishers = {"claude": "anthropic", "gpt": "openai", "gemini": "google", "grok": "xai",
                  "deepseek": "deepseek", "mistral": "mistral", "kimi": "moonshotai",
                  "qwen": "alibaba", "mimo": "xiaomi", "minimax": "minimax", "glm": "zai"}
    for key, offers in candidates.items():
        if key in defaults:
            continue
        publisher = key.split("/", 1)[0] if "/" in key else publishers.get(key.split("-", 1)[0])
        if publisher in offers:
            defaults[key] = offers[publisher]
        elif len(set(offers.values())) == 1:
            defaults[key] = next(iter(offers.values()))
        elif "openrouter" in offers:
            defaults[key] = offers["openrouter"]
    # Retired routes still occur in local conversation histories. Remap their
    # schedule indices only after the current sources have set all live rates.
    if previous:
        def retain(target, old):
            for key, value in sorted(old.items()):
                if key not in target:
                    target[key] = index(previous["schedules"][value])

        retain(defaults, previous["defaults"])
        for provider, old in sorted(previous["providers"].items()):
            retain(providers.setdefault(provider, {}), old)
    return dict(ccSwitchRevision=revision, modelsDevSha256=hashlib.sha256(api).hexdigest(),
                schedules=schedules, providers=providers, defaults=defaults)


if __name__ == "__main__":
    schema_file, api_file, revision, out, *prior = sys.argv[1:]
    if len(prior) > 1:
        raise SystemExit("Expected schema.rs api.json revision output.json [previous.json]")
    schema = Path(schema_file)
    previous = json.loads(Path(prior[0]).read_text(encoding="utf-8")) if prior else None
    data = build(schema.read_text(encoding="utf-8"), Path(api_file).read_bytes(), revision, previous)
    license_text = (schema.parents[3] / "LICENSE").read_text(encoding="utf-8")
    data["license"] = license_text.replace("Copyright (c) 2025 Jason Young",
        "Copyright (c) 2025 Jason Young (CC Switch)\nCopyright (c) 2025 models.dev")
    print({k: len(data[k]) for k in ("schedules", "providers", "defaults")})
    Path(out).write_text(json.dumps(data, indent=1, ensure_ascii=False, sort_keys=True) + "\n",
                         encoding="utf-8", newline="\n")
