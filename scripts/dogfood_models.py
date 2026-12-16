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

PyYAML is not required: the reader accepts the mapping, scalar and folded-block
subset this config uses, so it runs in the lab's isolated HOME where a
developer's user-site packages are absent.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path
from typing import Any, Dict, Iterable, Optional

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CONFIG = REPO_ROOT / "dogfood" / "models.yaml"
CONFIG_ENV = "LEVELER_DOGFOOD_CONFIG"
_BLOCK_MARKERS = {">", ">-", ">+", "|", "|-", "|+"}


class DogfoodConfigError(RuntimeError):
    """The dogfood model config is missing or does not satisfy its contract."""


def _scalar(raw: str, path: Path, line: int) -> Any:
    """One plain/quoted YAML scalar; flow syntax stays unsupported."""
    value = raw.strip()
    if not value:
        return ""
    if value[0] in "[{&*!%@`":
        raise DogfoodConfigError(
            f"{path}:{line}: unsupported YAML flow node (use block mappings)")
    if value[0] == "'":
        if len(value) < 2 or not value.endswith("'"):
            raise DogfoodConfigError(f"{path}:{line}: unterminated quoted scalar")
        return value[1:-1].replace("''", "'")
    if value[0] == '"':
        try:
            return json.loads(value)
        except ValueError:
            raise DogfoodConfigError(f"{path}:{line}: invalid double-quoted scalar") from None
    # A plain scalar ends at a comment that starts after whitespace.
    value = value.split(" #", 1)[0].rstrip()
    if value == "true":
        return True
    if value == "false":
        return False
    if value in ("null", "~"):
        return None
    return value


def _parse(text: str, path: Path) -> Dict[str, Any]:
    """Parse the config's YAML subset: nested mappings, scalars, block text."""
    lines = text.splitlines()
    root: Dict[str, Any] = {}
    stack: list[tuple[int, Dict[str, Any]]] = [(-1, root)]
    index = 0
    while index < len(lines):
        raw = lines[index]
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            index += 1
            continue
        leading = raw[: len(raw) - len(raw.lstrip(" "))]
        if "\t" in leading:
            raise DogfoodConfigError(f"{path}:{index + 1}: tabs are not valid indentation")
        indent = len(leading)
        key, separator, value = stripped.partition(":")
        if not separator or not key.strip():
            raise DogfoodConfigError(f"{path}:{index + 1}: expected `key: value`")
        while stack and indent <= stack[-1][0]:
            stack.pop()
        if not stack:
            raise DogfoodConfigError(f"{path}:{index + 1}: unexpected indentation")
        parent = stack[-1][1]
        name = key.strip()
        value = value.strip()
        if value in _BLOCK_MARKERS:
            block: list[str] = []
            block_indent: Optional[int] = None
            cursor = index + 1
            while cursor < len(lines):
                candidate = lines[cursor]
                if not candidate.strip():
                    block.append("")
                    cursor += 1
                    continue
                candidate_indent = len(candidate) - len(candidate.lstrip(" "))
                if candidate_indent <= indent:
                    break
                if block_indent is None:
                    block_indent = candidate_indent
                block.append(candidate[block_indent:])
                cursor += 1
            while block and not block[-1]:
                block.pop()
            if value.startswith(">"):
                # Folded text: adjacent lines join with a space, blank lines
                # separate paragraphs. The config's `status`/`notes` use this.
                paragraphs: list[str] = []
                current: list[str] = []
                for line in block:
                    if line.strip():
                        current.append(line.strip())
                    else:
                        if current:
                            paragraphs.append(" ".join(current))
                            current = []
                        paragraphs.append("")
                if current:
                    paragraphs.append(" ".join(current))
                parent[name] = "\n".join(paragraphs)
            else:
                parent[name] = "\n".join(block) + ("" if value.endswith("-") else "\n")
            index = cursor
            continue
        if not value:
            child: Dict[str, Any] = {}
            parent[name] = child
            stack.append((indent, child))
            index += 1
            continue
        parent[name] = _scalar(value, path, index + 1)
        index += 1
    return root


def _read(path: Path) -> Dict[str, Any]:
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        raise DogfoodConfigError(f"missing dogfood model config: {path}") from None
    data = _parse(text, path)
    if not isinstance(data, dict):
        raise DogfoodConfigError(f"{path}: top level must be a mapping")
    return data


def config_path(path: Optional[os.PathLike[str] | str] = None) -> Path:
    if path is not None:
        return Path(path)
    override = os.environ.get(CONFIG_ENV)
    return Path(override) if override else DEFAULT_CONFIG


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


def _dump_scalar(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if value is None:
        return "null"
    if isinstance(value, (int, float)):
        return str(value)
    text = str(value)
    if not text:
        return '""'
    ambiguous = (
        text[0] in "-?:,[]{}#&*!|>'\"%@` "
        or text[-1] == " "
        or ": " in text
        or " #" in text
        or "\n" in text
    )
    return json.dumps(text, ensure_ascii=False) if ambiguous else text


def _dump(node: Any, indent: int = 0) -> list[str]:
    pad = "  " * indent
    if isinstance(node, dict):
        lines: list[str] = []
        for key, value in node.items():
            if isinstance(value, dict):
                lines.append(f"{pad}{key}:")
                lines.extend(_dump(value, indent + 1))
            elif isinstance(value, list):
                lines.append(f"{pad}{key}:")
                for item in value:
                    lines.append(f"{'  ' * (indent + 1)}- {_dump_scalar(item)}")
            else:
                lines.append(f"{pad}{key}: {_dump_scalar(value)}")
        return lines
    if isinstance(node, list):
        return [f"{pad}- {_dump_scalar(item)}" for item in node]
    return [f"{pad}{_dump_scalar(node)}"]


def _cmd_show(args: argparse.Namespace) -> int:
    name = args.name or default_name(args.config)
    found = entry(name, args.config)
    print("\n".join(_dump({name: found})).rstrip())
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
