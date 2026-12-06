#!/usr/bin/env python3
"""Read PHP and Blade as data, and emit a reviewable connector candidate."""

from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import dataclass
import errno
from html.parser import HTMLParser
from itertools import chain
import json
import os
from pathlib import Path
import re
import stat
import sys

MAX_FILE_BYTES = 512 * 1024
MAX_EXPAND_STEPS = 512
MAX_EXPAND_DEPTH = 16
MAX_EXPAND_BYTES = 16_384
TOKEN = re.compile(
    r'''(?P<skip>[ \t\r\n]+|<\?(?:php|=)?|\?>|//[^\n]*|/\*[\s\S]*?\*/|\#[^\n]*)'''
    r'''|(?P<string>'(?:\\[\s\S]|[^'\\])*'|"(?:\\[\s\S]|[^"\\])*")'''
    r'''|(?P<word>\$?[A-Za-z_][A-Za-z_0-9\\]*|\\[A-Za-z_][A-Za-z_0-9\\]*)'''
    r'''|(?P<number>[0-9]+(?:\.[0-9]+)?)'''
    r'''|(?P<syntax>\?->|->|::|=>|\?\?|===|!==|==|!=|\|\||&&|\S)'''
)
FIELD = re.compile(r"config\[([a-zA-Z][a-zA-Z0-9_]*)\](\[\])?")
APPID = re.compile(r"[0-9a-f]{1,40}")
ROUTE = re.compile(r"/?[A-Za-z0-9_][A-Za-z0-9./_?&=:{},+%\[\]-]*\Z")


@dataclass(frozen=True)
class Atom:
    text: str
    kind: str


@dataclass(frozen=True)
class Group:
    opener: str
    children: tuple[Node, ...]


Node = Atom | Group


def parse(source: str) -> tuple[Node, ...]:
    """Build a balanced syntax tree. PHP outside the recognized grammar stays opaque."""
    frames: list[tuple[str, list[Node]]] = [("", [])]
    for match in TOKEN.finditer(source):
        tok = match[0]
        if match.lastgroup == "skip":
            continue
        if tok in ("(", "[", "{"):
            if len(frames) >= 96:
                raise ValueError("PHP syntax nesting exceeds the scanner limit")
            frames.append((tok, []))
        elif tok in (")", "]", "}"):
            if len(frames) == 1 or frames[-1][0] != {")": "(", "]": "[", "}": "{"}[tok]:
                raise ValueError("unbalanced PHP delimiters")
            opener, children = frames.pop()
            frames[-1][1].append(Group(opener, tuple(children)))
        else:
            frames[-1][1].append(Atom(tok, match.lastgroup or "syntax"))
    if len(frames) != 1:
        raise ValueError("unbalanced PHP delimiters")
    return tuple(frames[0][1])


def literal(node: Node) -> str | None:
    if not isinstance(node, Atom) or node.kind != "string":
        return None
    raw = node.text
    if raw[0] == '"' and ("$" in raw or "\\" in raw):
        # Double-quoted interpolation and PHP escape sequences are not guessed.
        return None
    if raw[0] == "'":
        return re.sub(r"\\(['\\])", r"\1", raw[1:-1])
    return raw[1:-1]


def spelling(node: Node) -> str:
    return node.text if isinstance(node, Atom) else node.opener


def split(nodes, delimiter):
    start = 0
    for i, node in enumerate(nodes):
        if spelling(node) == delimiter:
            yield nodes[start:i]
            start = i + 1
    yield nodes[start:]


def walk(nodes):
    yield nodes
    for node in nodes:
        if isinstance(node, Group):
            yield from walk(node.children)


def calls(nodes, names):
    for seq in walk(nodes):
        for i, node in enumerate(seq[:-1]):
            args = seq[i + 1]
            if spelling(node).lower() in names and isinstance(args, Group) and args.opener == "(":
                yield spelling(node), list(split(args.children, ","))


def methods(tree, class_name):
    body = next((
        node.children
        for seq in [tree]
        for i, node in enumerate(seq)
        if isinstance(node, Group) and node.opener == "{"
        and any(
            spelling(a).lower() == "class" and spelling(b) == class_name
            for a, b in zip(seq[:i], seq[1:i])
        )
    ), None)
    if body is None:
        # A braced namespace contains the class declaration one level deeper.
        for node in tree:
            if isinstance(node, Group) and node.opener == "{":
                found = methods(node.children, class_name)
                if found:
                    return found
        return {}
    result = {}
    for i in range(len(body) - 2):
        keyword, name, args = body[i:i + 3]
        if spelling(keyword).lower() != "function" or spelling(args) != "(":
            continue
        block = next((node for node in body[i + 3:] if spelling(node) in ("{", ";")), None)
        if isinstance(block, Group):
            result[spelling(name).lower()] = (args.children, block.children)
    return result


def bindings(nodes):
    """Recognize plain local assignments, without evaluating functions."""
    result = {}
    for statement in split(nodes, ";"):
        for i in range(1, len(statement)):
            if spelling(statement[i]) == "=":
                key = spelling(statement[i - 1])
                if key.startswith("$") and key != "$this":
                    result[key] = statement[i + 1:]
                break
    return result


def config_key(nodes, read_literal=literal):
    tokens = [spelling(n) for n in nodes]
    if (len(tokens) == 5 and tokens[:4] == ["$this", "->", "config", "->"]
            and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", tokens[4])):
        return tokens[4]
    if len(nodes) == 4 and [t.lower() for t in tokens[:3]] == ["$this", "->", "getconfigvalue"]:
        args = nodes[-1]
        if isinstance(args, Group) and args.children:
            return read_literal(args.children[0])
    return None


class ExpansionLimit(ValueError):
    def __init__(self, budget, limit):
        self.code = f"expression_{budget}_limit"
        super().__init__(f"expression expansion exceeds the {limit} {budget} limit")


@dataclass
class Expansion:
    remaining: int = MAX_EXPAND_STEPS

    def charge(self, steps):
        self.remaining -= steps
        if self.remaining < 0:
            raise ExpansionLimit("steps", MAX_EXPAND_STEPS)


def expanded_size(value, allowance=0):
    limit = MAX_EXPAND_BYTES + allowance
    size = len(value)
    if size <= limit and not value.isascii():
        for ch in value:
            code = ord(ch)
            size += (code > 0x7F) + (code > 0x7FF) + (code > 0xFFFF)
            if size > limit:
                break
    if size > limit:
        raise ExpansionLimit("bytes", MAX_EXPAND_BYTES)
    return size


def expansion_literal(node):
    if isinstance(node, Atom) and node.kind == "string":
        # Check the source token, less its quotes, before decoding its escapes.
        expanded_size(node.text, allowance=2)
    return literal(node)


def expression(nodes, symbols, locals_, budget, depth=0):
    """Fold only strings, concatenation, named locals, and known config/base shapes."""
    budget.charge(1 + len(nodes))
    if depth >= MAX_EXPAND_DEPTH:
        raise ExpansionLimit("depth", MAX_EXPAND_DEPTH)
    if not nodes:
        return None
    parts = iter(split(nodes, "."))
    first = next(parts)
    if len(first) != len(nodes):
        folded = []
        size = 0
        for part in chain((first,), parts):
            value = expression(part, symbols, locals_, budget, depth + 1)
            if value is None:
                return None
            size += expanded_size(value)
            if size > MAX_EXPAND_BYTES:
                raise ExpansionLimit("bytes", MAX_EXPAND_BYTES)
            folded.append(value)
        return "".join(folded)
    if len(nodes) == 1:
        single = nodes[0]
        value = expansion_literal(single)
        if value is not None:
            return value
        key = spelling(single)
        if key in symbols:
            return symbols[key]
        if key in locals_:
            return expression(locals_[key], symbols, locals_, budget, depth + 1)
    if key := config_key(nodes, expansion_literal):
        if key == "url":
            return "@"
        if expanded_size(key) + 2 > MAX_EXPAND_BYTES:
            raise ExpansionLimit("bytes", MAX_EXPAND_BYTES)
        return "{" + key + "}"
    if len(nodes) == 4 and spelling(nodes[2]).lower() in ("normaliseurl", "rtrim"):
        group = nodes[3]
        if isinstance(group, Group):
            budget.charge(len(group.children))
            first = next(split(group.children, ","))
            base = expression(first, symbols, locals_, budget, depth + 1)
            if base == "@":
                return base
    if len(nodes) == 2 and spelling(nodes[0]).lower() == "rtrim" and isinstance(nodes[1], Group):
        budget.charge(len(nodes[1].children))
        base = expression(next(split(nodes[1].children, ",")), symbols, locals_, budget, depth + 1)
        if base == "@":
            return base
    return None


def array(nodes):
    if len(nodes) == 1 and isinstance(nodes[0], Group) and nodes[0].opener == "[":
        return nodes[0].children
    if len(nodes) == 2 and spelling(nodes[0]).lower() == "array" and isinstance(nodes[1], Group):
        return nodes[1].children
    return ()


def mapping(nodes):
    for entry in split(array(nodes), ","):
        parts = list(split(entry, "=>"))
        if len(parts) == 2 and len(parts[0]) == 1:
            key = literal(parts[0][0])
            if key is not None:
                yield key, parts[1]


def returns(body):
    for seq in walk(body):
        for statement in split(seq, ";"):
            if statement and spelling(statement[0]).lower() == "return":
                yield statement[1:]


class FormHTML(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.fields = {}
        self.select = None
        self.option = None

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        match = FIELD.fullmatch(attrs.get("name") or "")
        if tag in ("input", "select", "textarea") and match:
            name, multiple = match.groups()
            kind = attrs.get("type") or "text"
            if tag == "select":
                kind = "multi_select" if multiple or "multiple" in attrs else "select"
                self.select = name
            self.fields[name] = field(name, kind)
        if tag == "option" and self.select is not None and attrs.get("value") is not None:
            self.option = [attrs["value"], ""]

    def handle_data(self, data):
        if self.option is not None:
            self.option[1] += data

    def handle_endtag(self, tag):
        if tag == "option" and self.option is not None and self.select is not None:
            v, label = self.option
            self.fields[self.select].setdefault("options", []).append({"value": v, "label": label.strip() or v})
            self.option = None
        if tag == "select":
            self.select = None
            self.option = None


def field(name, kind):
    kind = {
        "password": "secret", "number": "integer", "checkbox": "checkbox",
        "hidden": "hidden", "select": "select", "multi_select": "multi_select",
        "url": "url",
    }.get(kind, "text")
    if name == "override_url":
        kind = "url"
    if re.search(r"password|secret|token_value|^token$|api_?key|totp", name):
        kind = "secret"
    return {"key": name, "label": name.replace("_", " ").capitalize(), "kind": kind}


def blade_expressions(blade):
    """Scan forward once, even when an opener has no closing delimiter."""
    i = 0
    start = 0
    closer = ""
    while i < len(blade):
        if closer:
            if blade.startswith(closer, i):
                yield blade[start:i]
                i += len(closer)
                closer = ""
                continue
        else:
            if blade.startswith("{!!", i):
                closer = "!!}"
            elif blade.startswith("{{", i):
                closer = "}}"
            if closer:
                i += len(closer)
                start = i
                continue
        i += 1


def form_fields(blade, class_methods):
    html = FormHTML()
    html.feed(blade)
    found = html.fields
    form_methods = {"text", "input", "password", "hidden", "select", "number", "checkbox"}
    for form in blade_expressions(blade):
        if not re.match(r"\s*Form::", form):
            continue
        try:
            tree = parse(form)
        except ValueError:
            continue
        for method, args in calls(tree, form_methods):
            index = int(method.lower() == "input")
            if len(args) <= index or len(args[index]) != 1:
                continue
            key = literal(args[index][0])
            matched = FIELD.fullmatch(key or "")
            if not matched:
                continue
            name, multiple = matched.groups()
            if found.get(name, {}).get("kind") == "checkbox":
                continue
            kind = literal(args[0][0]) if index and len(args[0]) == 1 else method.lower()
            item = field(name, "multi_select" if kind == "select" and multiple else kind)
            if kind == "select" and len(args) > index + 1:
                options = args[index + 1]
                if not array(options) and any(spelling(t).lower() == "getavailablestats" for t in options):
                    options = next(returns(class_methods.get("getavailablestats", ((), ()))[1]), ())
                item["options"] = [
                    {"value": value, "label": literal(label[0])}
                    for value, label in mapping(options) if len(label) == 1 and literal(label[0]) is not None
                ]
            found[name] = item
    found.setdefault("enabled", {**field("enabled", "checkbox"), "default": "1"})
    return found


def read(dir_fd, name, optional=False):
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=dir_fd)
    except FileNotFoundError:
        if optional:
            return ""
        raise
    except OSError as exc:
        if exc.errno == errno.ELOOP:
            raise ValueError(f"{name} must not be a symlink") from exc
        raise
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise ValueError(f"{name} must be a regular file")
        if info.st_size > MAX_FILE_BYTES:
            raise ValueError(f"{name} exceeds {MAX_FILE_BYTES} bytes")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            data = stream.read(MAX_FILE_BYTES + 1)
    finally:
        os.close(fd)
    if len(data) > MAX_FILE_BYTES:
        raise ValueError(f"{name} exceeds {MAX_FILE_BYTES} bytes")
    return data.decode("utf-8-sig")


def endpoint(raw):
    if not raw or not raw.startswith("@"):
        return None, []
    raw = raw[1:].lstrip("/")
    if not ROUTE.fullmatch(raw) or any(p in (".", "..") for p in raw.split("?", 1)[0].split("/")):
        return None, []
    path, sep, query = raw.partition("?")
    if "{" in path or "}" in path:
        return None, []
    auth = []
    fixed = []
    if sep:
        for part in query.split("&"):
            name, _, value = part.partition("=")
            if m := re.fullmatch(r"{([A-Za-z_][A-Za-z0-9_]*)}", value):
                auth.append({"type": "query", "name": name, "field": m[1]})
            elif "{" in part or "}" in part:
                return None, []
            else:
                fixed.append(part)
    return path + ("?" + "&".join(fixed) if fixed else ""), auth


def attrs_headers(expr, class_methods, local, fold):
    """Find literal/symbolic headers in the actual request attributes."""
    if len(expr) == 1:
        expr = local.get(spelling(expr[0]), expr)
    indexed_attrs = {}
    if len(expr) == 4 and [spelling(n) for n in expr[:2]] == ["$this", "->"]:
        helper = class_methods.get(spelling(expr[2]).lower())
        if helper:
            local = bindings(helper[1])
            expr = next(returns(helper[1]), ())
            if len(expr) == 1:
                var = spelling(expr[0])
                expr = local.get(var, expr)
                for statement in split(helper[1], ";"):
                    if len(statement) < 4 or spelling(statement[0]) != var or spelling(statement[2]) != "=":
                        continue
                    key = statement[1]
                    if isinstance(key, Group) and key.opener == "[" and len(key.children) == 1:
                        text = literal(key.children[0])
                        if text is not None:
                            indexed_attrs[text] = statement[3:]
    attrs = {**dict(mapping(expr)), **indexed_attrs}
    headers = attrs.get("headers", ())
    auth = []
    unresolved = bool(expr) and not bool(attrs)
    unresolved |= bool(attrs.keys() - {"headers", "auth"})
    if "auth" in attrs:
        args = list(split(array(attrs["auth"]), ","))
        values = [fold(v, {}, local) for v in args[:2]]
        if len(values) == 2 and all(v and re.fullmatch(r"{[A-Za-z_][A-Za-z0-9_]*}", v) for v in values):
            user, password = values
            auth.append({"type": "basic", "username": user[1:-1], "password": password[1:-1]})
        else:
            unresolved = True
    for name, val in mapping(headers):
        folded = fold(val, {}, local)
        if folded is None:
            unresolved = True
            continue
        match = re.fullmatch(r"([^{}]*){([A-Za-z_][A-Za-z0-9_]*)}([^{}]*)", folded)
        if match:
            item = {"type": "header", "name": name, "field": match[2]}
            if match[1]:
                item["prefix"] = match[1]
            if match[3]:
                item["suffix"] = match[3]
            auth.append(item)
        elif name.lower() in ("accept", "content-type", "ocs-apirequest"):
            auth.append({"type": "static_header", "name": name, "value": folded})
        else:
            # Do not publish literal credentials, cookies, or unsupported templates.
            unresolved = True
    return auth, unresolved


def paths(expr):
    """Read static property/array paths without treating dynamic names as literals."""
    for seq in walk(expr):
        for i, node in enumerate(seq):
            root = spelling(node)
            if not root.startswith("$") or root == "$this":
                continue
            j = i + 1
            parts = []
            while j < len(seq):
                part = seq[j]
                if spelling(part) in ("->", "?->") and j + 1 < len(seq):
                    key = spelling(seq[j + 1])
                    if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", key) or (
                        j + 2 < len(seq) and spelling(seq[j + 2]) == "("
                    ):
                        break
                    parts.append(key)
                    j += 2
                elif isinstance(part, Group) and part.opener == "[" and len(part.children) == 1:
                    key = literal(part.children[0])
                    token = spelling(part.children[0])
                    if key is None and not token.isdecimal():
                        break
                    parts.append(token if key is None else key)
                    j += 1
                else:
                    break
            if parts:
                yield root, parts


def trace_request(expr, local, requests, outgoing, seen=frozenset(), memo=None, budget=None):
    """Associate a decoder argument with a uniquely resolved request expression."""
    if memo is None:
        memo = {}
    if budget is None:
        budget = [256]

    def resolve(node_expr, active):
        if budget[0] <= 0:
            return set(), False, True
        budget[0] -= 1
        found = {requests[args[0]]["id"] for _, args in calls(node_expr, outgoing)
                 if args and args[0] in requests}
        if len(found) > 1:
            return found, False, False
        cycled = False
        truncated = False
        for seq in walk(node_expr):
            for node in seq:
                key = spelling(node)
                if key not in local:
                    continue
                if key in active:
                    cycled = True
                    continue
                if len(active) >= 12:
                    truncated = True
                    continue
                if key in memo:
                    found.update(memo[key])
                else:
                    sub, sub_cycled, sub_truncated = resolve(local[key], active | {key})
                    if not sub_cycled and not sub_truncated:
                        memo[key] = sub
                    else:
                        cycled = cycled or sub_cycled
                        truncated = truncated or sub_truncated
                    found.update(sub)
                if len(found) > 1:
                    return found, cycled, truncated
        return found, cycled, truncated

    found, _, truncated = resolve(expr, seen)
    return found, truncated


def inspect(directory, *, enhanced_only=False):
    name = directory.name
    if not enhanced_only and not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
        raise ValueError("expected a local app class directory")
    try:
        dir_fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError as exc:
        if exc.errno in (errno.ENOTDIR, errno.ELOOP):
            raise ValueError("expected a local app class directory, not a symlink or other file") from exc
        raise
    try:
        try:
            raw_meta = read(dir_fd, "app.json")
        except FileNotFoundError:
            if enhanced_only:
                return None
            raise
        try:
            meta = json.loads(raw_meta)
        except RecursionError as exc:
            raise ValueError("app.json nesting exceeds the JSON parser limit") from exc
        if enhanced_only and (not isinstance(meta, dict) or meta.get("enhanced") is not True):
            return None
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
            raise ValueError("expected a local app class directory")
        if not isinstance(meta, dict) or not isinstance(meta.get("appid"), str) or not APPID.fullmatch(meta["appid"]):
            raise ValueError("app.json does not specify a hexadecimal appid")
        blade = read(dir_fd, "config.blade.php", optional=True)
        source = read(dir_fd, name + ".php", optional=True)
    finally:
        os.close(dir_fd)
    return inspect_sources(name, meta, blade, source)


def inspect_sources(name, meta, blade, source):
    notes = []
    expansion_errors = set()

    def fold(nodes, symbols, locals_):
        try:
            return expression(nodes, symbols, locals_, Expansion())
        except ExpansionLimit as exc:
            if exc.code not in expansion_errors:
                expansion_errors.add(exc.code)
                notes.append({"code": exc.code, "message": str(exc)})
            return None

    tree = ()
    if source:
        try:
            tree = parse(source)
        except ValueError as exc:
            notes.append(str(exc))
    else:
        notes.append("class source missing")
    class_methods = methods(tree, name)
    fields = form_fields(blade, class_methods)
    for seq in walk(tree):
        for i in range(len(seq)):
            key = config_key(seq[i:i + 5]) or config_key(seq[i:i + 4])
            if key and key != "url":
                fields.setdefault(key, field(key, "text"))
    stats = []
    pairs = []
    steps = {"test": [], "poll": []}
    inferred = []
    dynamic = False
    stateful = any(spelling(node).lower() in ("curl_init", "curl_setopt", "websocketclient", "cookiejar")
                   for seq in walk(tree) for node in seq)
    stateful |= any(k in class_methods for k in ("login", "authenticate", "apicall", "logout"))
    default_verb = next((
        literal(seq[i + 2]) for seq in walk(tree) for i in range(len(seq) - 2)
        if spelling(seq[i]) == "$method" and spelling(seq[i + 1]) == "="
    ), "GET")
    if default_verb not in (None, "GET"):
        notes.append(f"class default HTTP method is {default_verb}")
    stateful |= any(spelling(node) == "TrueNASApiTrait" for seq in walk(tree) for node in seq)
    url_args, url_body = class_methods.get("url", ((), ()))
    formal = spelling(url_args[0]) if url_args else "$endpoint"
    local_url = bindings(url_body)
    outgoing = {"execute", "apptest", "executecurl", "fetchapi", "apicall"}
    methods_to_read = [("test", "test"), ("livestats", "poll")]
    for method, kind in methods_to_read:
        _, body = class_methods.get(method, ((), ()))
        local = bindings(body)
        requests = {}
        for action, args in calls(body, outgoing):
            if not args:
                continue
            url_call = next(calls(args[0], {"url"}), None)
            raw_args = url_call[1][0] if url_call and url_call[1] else args[0]
            leaf = fold(raw_args, {}, local)
            raw = None
            if leaf is not None:
                if url_call:
                    raw = next((v for expr in returns(url_body)
                                if (v := fold(expr, {formal: leaf}, local_url)) is not None), None)
                elif action.lower() in ("fetchapi", "apicall"):
                    dynamic = True
                else:
                    raw = leaf
            path, auth = endpoint(raw)
            attrs, unresolved = attrs_headers(args[1], class_methods, local, fold) if len(args) > 1 else ([], False)
            verb = default_verb
            if len(args) > 3:
                verb = literal(args[3][0]) if len(args[3]) == 1 else None
            if not path or unresolved or verb != "GET":
                dynamic = True
            entry = {"in": method, "call": action, "endpoint": path, "argument": leaf,
                     "auth": auth + attrs, "method": verb}
            inferred.append(entry)
            if path and not unresolved and verb == "GET":
                ident = f"{kind}_{len(steps[kind]) + 1}"
                item = {"id": ident, "path": path, **({"auth": auth + attrs} if auth or attrs else {})}
                steps[kind].append(item)
                requests[args[0]] = item
        if kind == "poll":
            for root, parts in dict.fromkeys((root, tuple(parts)) for root, parts in paths(body)):
                decoder = next(calls(local.get(root, ()), {"json_decode", "simplexml_load_string"}), None)
                if not decoder or not decoder[1]:
                    continue
                is_xml = decoder[0].lower() == "simplexml_load_string"
                if is_xml:
                    path = "/".join(parts)
                elif all("." not in part for part in parts):
                    path = ".".join(parts)
                else:
                    path = "#/" + "/".join(p.replace("~", "~0").replace("/", "~1") for p in parts)
                ids, truncated = trace_request(decoder[1][0], local, requests, outgoing)
                item = {"root": root, "path": path, "decoder": "xml" if is_xml else "json"}
                if truncated:
                    if "trace_limit" not in expansion_errors:
                        expansion_errors.add("trace_limit")
                        notes.append({
                            "code": "trace_limit",
                            "message": "request tracing hit its depth or work budget; verify statistic bindings manually",
                        })
                elif len(ids) == 1:
                    ident = next(iter(ids))
                    item["step"] = ident
                    step = next(s for s in steps[kind] if s["id"] == ident)
                    if is_xml:
                        step["response"] = "xml"
                    key = parts[-1]
                    pairs.append({"id": f"stat_{len(pairs) + 1}", "step": ident, "path": path,
                                  "label": key.replace("_", " ").capitalize()})
                stats.append(item)
    # Legacy metadata is useful evidence, but can disagree with the class.
    legacy = meta.get("config")
    candidates = []
    if isinstance(legacy, dict):
        candidates = [
            {"label": value.get("name"), "path": value.get("key"), "endpoint": value.get("url")}
            for key, value in legacy.items() if key.startswith("stat") and isinstance(value, dict)
        ]
    if not meta.get("enhanced"):
        tier = "launcher"
    elif stateful:
        tier = "adapter_review"
        notes.append("stateful or custom transport calls require review")
    elif dynamic or expansion_errors or not steps["poll"] or len(steps["poll"]) > 4 or len(steps["test"]) > 4:
        tier = "manual_review"
    else:
        tier = "declarative_draft"
    if dynamic:
        notes.append("unresolved request URL, attributes, method, or dynamic PHP call")
    if not class_methods:
        notes.append("class methods could not be resolved")
    for value in fields.values():
        if value["kind"] in ("select", "multi_select") and not value.get("options"):
            notes.append(f"resolve options for {value['key']}")
    if not pairs:
        notes.append("map response fields and labels manually")
    notes.append("validate auth, defaults, response shape and rendering against local mock fixtures")
    draft = {"appid": meta["appid"], "name": name, "fields": list(fields.values()),
             "test": steps["test"][:4], "poll": steps["poll"][:4],
             "pairs": [p for p in pairs if p["step"] in {s["id"] for s in steps["poll"][:4]}]}
    report = {"class": name, "appid": meta["appid"], "tier": tier, "endpoints": inferred,
              "fields": list(fields.values()), "stats": stats, "legacy_stats": candidates,
              "diagnostics": notes}
    return draft, report


def toml(value):
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{key} = {toml(val)}" for key, val in value.items()) + " }"
    if isinstance(value, list):
        return "[" + ", ".join(map(toml, value)) + "]"
    # JSON and TOML share these string escapes, except the unescaped DEL.
    return json.dumps(value, ensure_ascii=False).replace("\x7f", "\\u007F")


def render(draft):
    lines = ["# Draft from static source inspection. Review before enabling.",
             f"appid = {toml(draft['appid'])}", f"name = {toml(draft['name'])}"]
    for table in ("fields", "test", "poll", "pairs"):
        for item in draft[table]:
            lines.extend(["", f"[[{table}]]", *(f"{key} = {toml(value)}" for key, value in item.items())])
    if not draft["poll"]:
        lines += ["", "# No static poll extracted. Add a verified request or adapter."]
    return "\n".join(lines) + "\n"


def error_message(exc):
    if isinstance(exc, RecursionError):
        return "input nesting exceeds the converter limit"
    return str(exc)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("app", type=Path, nargs="?")
    cli.add_argument("--batch", type=Path)
    cli.add_argument("--summary", action="store_true", help="omit per-app reports from batch stdout")
    cli.add_argument("--out", type=Path, help="write the draft here instead of stdout")
    cli.add_argument("--json-diagnostics", action="store_true", help="emit structured diagnostics to stderr")
    options = cli.parse_args(argv)
    if bool(options.app) == bool(options.batch):
        cli.error("specify one app directory or --batch")
    if options.batch and options.out or options.summary and not options.batch:
        cli.error("--out is for a single app and --summary is for batch mode")
    try:
        if options.batch:
            reports = []
            failures = []
            for directory in sorted(options.batch.iterdir()):
                try:
                    if not (stat.S_ISDIR(mode := directory.lstat().st_mode) or stat.S_ISLNK(mode)):
                        continue
                    result = inspect(directory, enhanced_only=True)
                    if result is not None:
                        report = result[1]
                        # Check serializability at the depth used by the final batch report.
                        json.dumps({"apps": [report]}, indent=2)
                        reports.append(report)
                except (OSError, ValueError, RecursionError) as exc:
                    failures.append({"class": directory.name, "error": error_message(exc)})
            summary = {"enhanced": len(reports), "tiers": dict(sorted(Counter(
                entry["tier"] for entry in reports).items())), "failures": len(failures)}
            payload = {"summary": summary, "apps": reports, "failures": failures}
            print(json.dumps(summary if options.summary else payload, indent=2))
            if options.json_diagnostics:
                print(json.dumps(payload), file=sys.stderr)
        else:
            draft, report = inspect(options.app)
            source = render(draft)
            diagnostics = json.dumps(report) if options.json_diagnostics else None
            if options.out:
                options.out.write_text(source, encoding="utf-8")
            else:
                print(source, end="")
            if diagnostics is not None:
                print(diagnostics, file=sys.stderr)
            else:
                print(f"{report['class']}: {report['tier']}", file=sys.stderr)
                for note in report["diagnostics"]:
                    print(f"- {note if isinstance(note, str) else note['message']}", file=sys.stderr)
    except (OSError, ValueError, RecursionError) as exc:
        message = error_message(exc)
        if options.json_diagnostics:
            cli.exit(1, json.dumps({"error": message}) + "\n")
        cli.exit(1, f"conversion failed: {message}\n")


if __name__ == "__main__":
    main()
