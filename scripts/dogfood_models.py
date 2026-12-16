#!/usr/bin/env python3
"""Read the local dogfood / cross-client model config.

The config lives at `dogfood/models.yaml` in the repository root. That file is
local-only: it records which provider models this machine can actually reach,
including per-client references for comparisons. Set
`LEVELER_DOGFOOD_CONFIG=/path/to/models.yaml` to use another file.

The file is read, never written. Scripts use `ref()` for the CodeLeveler model
reference; comparison drivers use the other `refs` entries.

CLI:
    python3 scripts/dogfood_models.py list [--all]
    python3 scripts/dogfood_models.py show [NAME]
    python3 scripts/dogfood_models.py ref [NAME] [--client codeleveler]

PyYAML is required (`python3 -m pip install pyyaml`). The repo's config files
are YAML already; the loader keeps the same format rather than inventing one.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path
from typing import Any, Dict, Iterable, Optional

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CONFIG = REPO_ROOT / "dogfood" / "models.yaml"
CONFIG_ENV = "LEVELER_DOGFOOD_CONFIG"


class DogfoodConfigError(RuntimeError):
    """The dogfood model config is missing or does not satisfy its contract."""


def config_path(path: Optional[os.PathLike[str] | str] = None) -> Path:
    if path is not None:
        return Path(path)
    override = os.environ.get(CONFIG_ENV)
    return Path(override) if override else DEFAULT_CONFIG


def _read(path: Path) -> Dict[str, Any]:
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        raise DogfoodConfigError(f"missing dogfood model config: {path}") from None
    try:
        data = yaml.safe_load(text)
    except yaml.YAMLError as exc:
        raise DogfoodConfigError(f"invalid YAML in {path}: {exc}") from None
    if not isinstance(data, dict):
        raise DogfoodConfigError(f"{path}: top level must be a mapping")
    return data


def _validate(data: Dict[str, Any], path: Path) -> None:
    default = data.get("default")
    models = data.get("models")
    if not isinstance(default, str) or not default:
        raise DogfoodConfigError(f"{path}: `default` must be a model name")
    if not isinstance(models, dict) or not models:
        raise DogfoodConfigError(f"{path}: `models` must be a non-empty mapping")

    for name, entry in models.items():
        if not isinstance(name, str) or not name:
            raise DogfoodConfigError(f"{path}: model names must be non-empty strings")
        if not isinstance(entry, dict):
            raise DogfoodConfigError(f"{path}: model {name!r} must be a mapping")
        if not entry.get("enabled", True):
            continue
        if not isinstance(entry.get("model_id"), str) or not entry["model_id"]:
            raise DogfoodConfigError(f"{path}: model {name!r} needs a `model_id`")
        refs = entry.get("refs")
        if not isinstance(refs, dict) or not isinstance(refs.get("codeleveler"), str) or not refs["codeleveler"]:
            raise DogfoodConfigError(
                f"{path}: model {name!r} needs `refs.codeleveler` so dogfood can select it"
            )

    default_entry = models.get(default)
    if not isinstance(default_entry, dict):
        raise DogfoodConfigError(f"{path}: default model {default!r} is not defined")
    if not default_entry.get("enabled", True):
        raise DogfoodConfigError(f"{path}: default model {default!r} is disabled")


def load(path: Optional[os.PathLike[str] | str] = None) -> Dict[str, Any]:
    """Load and validate the config. Raises DogfoodConfigError on any defect."""
    resolved = config_path(path)
    data = _read(resolved)
    _validate(data, resolved)
    return data


def models(
    path: Optional[os.PathLike[str] | str] = None,
    include_disabled: bool = False,
) -> Dict[str, Any]:
    """Return model entries in file order; disabled entries are excluded by default."""
    data = load(path)
    return {
        name: entry
        for name, entry in data["models"].items()
        if include_disabled or entry.get("enabled", True)
    }


def default_name(path: Optional[os.PathLike[str] | str] = None) -> str:
    return load(path)["default"]


def entry(
    name: str,
    path: Optional[os.PathLike[str] | str] = None,
) -> Dict[str, Any]:
    """Return one model entry by name, including disabled entries."""
    data = load(path)
    found = data["models"].get(name)
    if not isinstance(found, dict):
        raise DogfoodConfigError(f"{config_path(path)}: unknown model {name!r}")
    return found


def model(
    name: Optional[str] = None,
    path: Optional[os.PathLike[str] | str] = None,
) -> Dict[str, Any]:
    """Return one enabled model entry; `name=None` selects the configured default."""
    data = load(path)
    selected = name or data["default"]
    found = entry(selected, path)
    if not found.get("enabled", True):
        raise DogfoodConfigError(f"{config_path(path)}: model {selected!r} is disabled")
    return found


def _missing_capabilities(entry: Dict[str, Any], required: Dict[str, bool]) -> Iterable[str]:
    capabilities = entry.get("capabilities") or {}
    if not isinstance(capabilities, dict):
        return list(required)
    return [key for key, wanted in required.items() if wanted and not capabilities.get(key)]


def ref(
    name: Optional[str] = None,
    client: str = "codeleveler",
    path: Optional[os.PathLike[str] | str] = None,
    require: Optional[Dict[str, bool]] = None,
) -> str:
    """Return the model reference for one client (default: CodeLeveler)."""
    data = load(path)
    selected = name or data["default"]
    entry = data["models"].get(selected)
    if not isinstance(entry, dict):
        raise DogfoodConfigError(f"{config_path(path)}: unknown model {selected!r}")
    if not entry.get("enabled", True):
        raise DogfoodConfigError(f"{config_path(path)}: model {selected!r} is disabled")
    if require:
        missing = list(_missing_capabilities(entry, require))
        if missing:
            raise DogfoodConfigError(
                f"{config_path(path)}: model {selected!r} lacks required capabilities: {', '.join(missing)}"
            )
    refs = entry.get("refs") or {}
    if not isinstance(refs, dict) or not isinstance(refs.get(client), str) or not refs[client]:
        raise DogfoodConfigError(
            f"{config_path(path)}: model {selected!r} has no `refs.{client}`"
        )
    return refs[client]


def selected_ref(
    client: str = "codeleveler",
    path: Optional[os.PathLike[str] | str] = None,
    require: Optional[Dict[str, bool]] = None,
) -> str:
    """Return LEVELER_DOGFOOD_MODEL when set, else the configured model ref.

    The environment variable is the existing explicit override used by dogfood
    runs; it wins over the file so a one-off run never edits the config.
    """
    override = os.environ.get("LEVELER_DOGFOOD_MODEL")
    if override:
        return override
    return ref(None, client=client, path=path, require=require)


def _cmd_list(args: argparse.Namespace) -> int:
    entries = models(args.config, include_disabled=args.all)
    default = default_name(args.config)
    for name, entry in entries.items():
        marker = "*" if name == default else " "
        state = "" if entry.get("enabled", True) else " [disabled]"
        print(f"{marker} {name}  {entry.get('model_id', '')}{state}")
    return 0


def _cmd_show(args: argparse.Namespace) -> int:
    name = args.name or default_name(args.config)
    found = entry(name, args.config)
    print(yaml.safe_dump({name: found}, sort_keys=False, allow_unicode=True).rstrip())
    return 0


def _cmd_ref(args: argparse.Namespace) -> int:
    require = {"vision": True} if args.vision else None
    print(ref(args.name, client=args.client, path=args.config, require=require))
    return 0


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--config", default=None, help=f"config path (default: ${CONFIG_ENV} or {DEFAULT_CONFIG})")
    sub = parser.add_subparsers(dest="command", required=True)

    p_list = sub.add_parser("list", help="list enabled models")
    p_list.add_argument("--all", action="store_true", help="include disabled entries")
    p_list.set_defaults(func=_cmd_list)

    p_show = sub.add_parser("show", help="show one model entry")
    p_show.add_argument("name", nargs="?")
    p_show.set_defaults(func=_cmd_show)

    p_ref = sub.add_parser("ref", help="print a client model reference")
    p_ref.add_argument("name", nargs="?")
    p_ref.add_argument("--client", default="codeleveler")
    p_ref.add_argument("--vision", action="store_true", help="require image input")
    p_ref.set_defaults(func=_cmd_ref)

    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except DogfoodConfigError as exc:
        print(f"dogfood_models: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
