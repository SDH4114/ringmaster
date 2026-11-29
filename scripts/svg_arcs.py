"""Rewrites SVG path data so arc flags are separate numbers.

Minified SVGs write arcs like `a14 14 0 01-4.45 3` (flags "0" and "1"
packed together); AppKit's SVG renderer misreads that. Usage:
python3 scripts/svg_arcs.py in.svg out.svg
"""
import re
import sys

NUM = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")


def tokens(d):
    i, out = 0, []
    while i < len(d):
        c = d[i]
        if c.isalpha():
            out.append(c)
            i += 1
        elif c in " ,\t\n\r":
            i += 1
        else:
            m = NUM.match(d, i)
            if not m:
                raise ValueError(f"bad path data at {i}: {d[i:i+10]!r}")
            out.append(m.group())
            i = m.end()
    return out


def fix(d):
    out, cmd, k, i = [], "", 0, 0
    raw = d
    pos = 0
    # Walk characters so arc flags (single 0/1 digits) split correctly.
    while pos < len(raw):
        c = raw[pos]
        if c.isalpha():
            cmd, k = c, 0
            out.append(c)
            pos += 1
            continue
        if c in " ,\t\n\r":
            pos += 1
            continue
        if cmd in "aA" and k % 7 in (3, 4):
            out.append(c)  # a flag is one character
            pos += 1
        else:
            m = NUM.match(raw, pos)
            if not m:
                raise ValueError(f"bad path data at {pos}: {raw[pos:pos+10]!r}")
            out.append(m.group())
            pos = m.end()
        k += 1
    return " ".join(out)


def main():
    text = open(sys.argv[1]).read()
    text = re.sub(r'\bd="([^"]*)"', lambda m: f'd="{fix(m.group(1))}"', text)
    open(sys.argv[2], "w").write(text)


if __name__ == "__main__":
    main()
