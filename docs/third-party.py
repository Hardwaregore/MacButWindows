"""Writes THIRD-PARTY.md: every crate that ends up in MacButWindows.exe, with its licence text.
Run it from the repository's root after Cargo.lock has changed: python docs/third-party.py
Needs only cargo and the sources cargo has already downloaded."""
import json, re, subprocess, sys
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
# When a crate offers a choice, the first of these that it offers.
CHOICE = ["MIT", "Zlib", "BSD-3-Clause", "BSD-2-Clause", "BSL-1.0", "Unlicense", "Apache-2.0", "LicenseRef-Slint-Royalty-free-2.0"]
# How the file with a licence's text is recognised.
SIGN = {
    "MIT": "permission is hereby granted, free of charge, to any person obtaining a copy", "Zlib": "origin of this software must not be misrepresented",
    "BSD-3-Clause": "neither the name of", "BSD-2-Clause": "redistributions in binary form must reproduce", "BSL-1.0": "boost software license",
    "Unlicense": "free and unencumbered software", "Apache-2.0": "apache license", "Unicode-3.0": "unicode license v3",
    "CC0-1.0": "cc0 1.0 universal", "LicenseRef-Slint-Royalty-free-2.0": "slint royalty-free",
}

def cargo(*args):
    return subprocess.run(["cargo", *args, "--offline"], capture_output=True, text=True, encoding="utf-8", check=True).stdout

def flat(text): return re.sub(r"\s+", " ", re.sub(r"[#*>`]", "", text)).strip().lower()

def chosen(expression):
    """The licences we use the crate under. All parts of an AND, one part of each OR."""
    parts = [p.strip("() ") for p in re.split(r"\bAND\b", expression.replace("/", " OR "))]
    offers = [[o.strip("() ") for o in p.split(" OR ")] for p in parts]
    return [next((c for c in CHOICE if c in o), o[0]) for o in offers]

def licence_files(folder):
    found = [p for p in folder.rglob("*") if p.is_file() and re.match(r"(licen[cs]e|copying|unlicense|notice)", p.name, re.I) and len(p.relative_to(folder).parts) <= 2]
    return [p.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip() for p in sorted(found)]

def main():
    meta = {(p["name"], p["version"]): p for p in json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))["packages"]}
    tree = cargo("tree", "-p", "mbw-app", "-e", "normal,no-proc-macro", "--target", TARGET, "--prefix", "none", "-f", "{p}")
    used = sorted({(m[1], m[2]) for m in re.finditer(r"^(\S+) v(\S+)", tree, re.M) if not m[1].startswith("mbw-")})

    rows, texts, missing = [], {}, []   # texts: licence -> normalised text -> [text, crates, copyright lines]
    for key in used:
        crate = meta[key]
        name, version, expression = *key, crate["license"] or "see its licence file"
        use = chosen(expression)
        rows.append(f"| [{name}]({crate['repository'] or 'https://crates.io/crates/' + name}) | {version} | {expression} | {', '.join(use)} |")
        files = licence_files(Path(crate["manifest_path"]).parent)
        for licence in use:
            sign = SIGN.get(licence)
            text = next((f for f in files if sign and sign in flat(f)), None)
            if text is None: missing.append((licence, name, crate["authors"])); continue
            notices = []
            if licence in ("MIT", "Zlib"):  # the same words for everybody, only the copyright line differs
                start = text.lower().find("permission is hereby granted" if licence == "MIT" else "this software is provided")
                notices = [l.strip(" #*") for l in text[:start].splitlines() if re.match(r"\W*(copyright|\(c\)|©)", l, re.I)]
                text = text[start:]
            entry = texts.setdefault(licence, {}).setdefault(flat(text), [text, [], []])
            entry[1].append(name); entry[2].append(f"- {name}: {'; '.join(notices)}" if notices else f"- {name}")

    out = ["# Third-party software in MacButWindows", "",
           f"MacButWindows.exe contains the {len(rows)} Rust crates below and the Rust standard library (MIT OR Apache-2.0, https://github.com/rust-lang/rust).",
           "The settings window is made with Slint, https://slint.dev , under the Slint Royalty-free licence 2.0.",
           "The table of Option characters comes from Unicode CLDR 42 (`en-t-k0-osx`), Unicode License v3.", "",
           "This file is written by `docs/third-party.py`. Run it again after `Cargo.lock` has changed.", "",
           "| Crate | Version | Offered under | Used under |", "|---|---|---|---|", *rows, "", "# Licence texts"]
    for licence, versions in sorted(texts.items()):
        for text, crates, notices in sorted(versions.values(), key=lambda v: -len(v[1])):
            out += ["", f"## {licence}: {', '.join(crates) if len(crates) < 9 else f'{len(crates)} crates'}", ""]
            if licence in ("MIT", "Zlib"): out += [*notices, ""]
            elif len(crates) >= 9: out += [", ".join(crates), ""]
            out += ["```text", text.replace("```", "'''"), "```"]
    if missing:
        out += ["", "## Crates that come without a licence file", "", "Their package information names the licence; its text is above.", ""]
        out += [f"- {name}: {licence}" + (f", by {', '.join(re.sub(r' *<.*?>', '', a) for a in authors)}" if authors else "") for licence, name, authors in missing]
        for licence in {m[0] for m in missing} - set(texts): print("no text at all for", licence, file=sys.stderr)
    Path("THIRD-PARTY.md").write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print(len(rows), "crates,", sum(map(len, texts.values())), "texts,", len(missing), "without a file")

main()
