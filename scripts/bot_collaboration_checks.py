"""Offline helpers for Bot dogfood probes. Never used by the product runtime.

Call reserve immediately before each external HTTP attempt, then settle once
in a finally block. Drain before closing the requesting client or fixture.
Only pass sanitized projections to recovery_changes.
"""

from __future__ import annotations

import threading


class RequestBudget:
    """Limit external test traffic, independent of product usage accounting."""

    def __init__(self, requests: int, tokens: int, *, reserve_tokens: int):
        if min(requests, tokens, reserve_tokens) < 1:
            raise ValueError("positive request, token and in-flight limits required")
        self.requests = requests
        self.tokens = tokens
        self.reserve_tokens = reserve_tokens
        self.count = self.reported = 0
        self.unknown: set[int] = set()
        self._pending: set[int] = set()
        self._closed = False
        self._condition = threading.Condition()

    def reserve(self) -> int | None:
        with self._condition:
            projected = self.reported + self.reserve_tokens * (1 + len(self._pending))
            if self._closed or self.count >= self.requests or projected > self.tokens:
                self._closed = True
                return None
            self.count += 1
            self._pending.add(self.count)
            return self.count

    def settle(self, attempt: int, total_tokens: int | None) -> None:
        with self._condition:
            if attempt not in self._pending:
                raise ValueError("unknown or already settled HTTP attempt")
            if type(total_tokens) is int and total_tokens > 0:
                self.reported += total_tokens
            else:
                self.unknown.add(attempt)
                self._closed = True
            self._pending.remove(attempt)
            self._condition.notify_all()

    def drain(self, timeout: float) -> bool:
        with self._condition:
            self._closed = True
            return self._condition.wait_for(lambda: not self._pending, timeout)


# Only protocol field names are safe in diagnostics. In particular a JSON
# object's key may itself be a credential or part of the user's data.
_PUBLIC_FIELDS = frozenset(
    "messages role content name model tools tool_calls function arguments parameters "
    "description reasoning_content type text properties".split()
)


def privacy_violation(document, forbidden):
    """Return the field path and policy category, never matched text."""

    def visit(item, path):
        if isinstance(item, dict):
            for key, value in item.items():
                child = key if key in _PUBLIC_FIELDS else "*"
                field = f"{path}.{child}" if path else child
                found = visit(key, field) or visit(value, field)
                if found:
                    return found
        elif isinstance(item, list):
            for index, value in enumerate(item):
                found = visit(value, f"{path}[{index}]")
                if found:
                    return found
        elif isinstance(item, str):
            for reason, literals in forbidden.items():
                if any(literal and literal in item for literal in literals):
                    return path, reason
        return None

    return visit(document, "")


def recovery_changes(before: dict, after: dict, *, interrupted=False) -> list[dict]:
    """Compare durable projections, excluding clocks, leases and transient UI.

    After a controlled interruption, an in-flight Worker may settle. A new
    Worker, repeated attempt or change to an existing terminal is a failure.
    The caller separately checks the terminal evidence for business success.
    """
    changes = []
    for field in sorted(before.keys() | after.keys()):
        old, new = before.get(field), after.get(field)
        if field in before and field in after and old == new:
            continue
        allowed = False
        if interrupted and field == "workers" and isinstance(old, dict) and isinstance(new, dict):
            allowed = old.keys() == new.keys() and all(
                state == new[key] or (
                    state in {"created", "preparing", "running", "waiting_user"}
                    and new[key] in {"completed", "failed", "interrupted", "unknown", "cancelled"}
                ) for key, state in old.items()
            )
        changes.append({"field": field, "before": old, "after": new, "allowed": allowed})
    return changes


def forward_stream(lines, send, inspect) -> bool:
    """Drain the admitted upstream stream even if the local caller leaves.

    Validate each line before forwarding it. Upstream read and validation
    failures propagate, while a disconnected downstream is reported separately.
    """
    connected = True
    for line in lines:
        inspect(line)
        if connected:
            try:
                send(line)
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                connected = False
    return connected
