"""Read the settings definitions out of the Nuvio dashboard bundle as data.

Usage: python -I parse_defs.py <bundle_dir> <defs.json>

<bundle_dir> holds the downloaded `page-*.js` chunk of /account. The script
parses the JavaScript object literals (`ti` = TV, `tw` = mobile and their
helper tables) with a small literal parser; the bundle is never executed.
Expressions it cannot read as data (arrow functions, `.map()` calls) are
kept as {"$expr": "<source>"} for convert.py. Reads and writes local files
only."""
import json, os, re, sys

src_dir, out = sys.argv[1], sys.argv[2]
name = [f for f in os.listdir(src_dir) if f.startswith("page-")][0]
s = open(os.path.join(src_dir, name), encoding="utf-8").read()

NUM = re.compile(r"-?\d+(\.\d+)?(e-?\d+)?")
IDENT = re.compile(r"[A-Za-z_$][\w$]*")
WORD = re.compile(r"[\w$]+")


class P:
    def __init__(self, s, i):
        self.s, self.i = s, i

    def ws(self):
        while self.s[self.i] in " \n\t\r":
            self.i += 1

    def raw_until_delim(self):
        st = self.i
        d = 0
        q = None
        while True:
            c = self.s[self.i]
            if q:
                if c == "\\":
                    self.i += 2
                    continue
                if c == q:
                    q = None
                self.i += 1
                continue
            if c in "\"'`":
                q = c
            elif c in "([{":
                d += 1
            elif c in ")]}":
                if d == 0:
                    break
                d -= 1
            elif c == "," and d == 0:
                break
            self.i += 1
        return self.s[st:self.i]

    def string(self):
        q = self.s[self.i]
        self.i += 1
        out = []
        while True:
            c = self.s[self.i]
            if c == "\\":
                n = self.s[self.i + 1]
                if n == "u":
                    out.append(chr(int(self.s[self.i + 2:self.i + 6], 16)))
                    self.i += 6
                    continue
                if n == "x":
                    out.append(chr(int(self.s[self.i + 2:self.i + 4], 16)))
                    self.i += 4
                    continue
                out.append({"n": "\n", "t": "\t"}.get(n, n))
                self.i += 2
                continue
            if c == q:
                self.i += 1
                break
            if q == "`" and c == "$" and self.s[self.i + 1] == "{":
                raise ValueError("template interpolation")
            out.append(c)
            self.i += 1
        return "".join(out)

    def after(self, v, st):
        self.ws()
        if self.s[self.i] in ",}];":
            return v
        self.i = st
        return {"$expr": self.raw_until_delim()}

    def value(self):
        self.ws()
        c = self.s[self.i]
        st = self.i
        try:
            if c == "{":
                return self.after(self.obj(), st)
            if c == "[":
                return self.after(self.arr(), st)
            if c in "\"'`":
                return self.after(self.string(), st)
            if self.s.startswith("!0", self.i) and not self.s[self.i + 2].isalnum():
                self.i += 2
                return self.after(True, st)
            if self.s.startswith("!1", self.i) and not self.s[self.i + 2].isalnum():
                self.i += 2
                return self.after(False, st)
            m = NUM.match(self.s, self.i)
            if m and not re.compile(r"[\w$]").match(self.s, m.end()):
                self.i = m.end()
                g = m.group()
                return self.after(float(g) if ("." in g or "e" in g) else int(g), st)
            m = IDENT.match(self.s, self.i)
            if m and m.group() == "null":
                self.i = m.end()
                return self.after(None, st)
            if m and m.group() not in ("function", "async", "new"):
                j = m.end()
                while self.s[j] == " ":
                    j += 1
                if self.s[j] in ",}]":
                    self.i = m.end()
                    return {"$ref": m.group()}
        except (ValueError, AssertionError):
            pass
        self.i = st
        return {"$expr": self.raw_until_delim()}

    def obj(self):
        self.i += 1
        o = {}
        while True:
            self.ws()
            if self.s[self.i] == "}":
                self.i += 1
                return o
            if self.s.startswith("...", self.i):
                self.i += 3
                o.setdefault("$spread", []).append(self.value())
            else:
                c = self.s[self.i]
                if c in "\"'":
                    k = self.string()
                else:
                    m = WORD.match(self.s, self.i)
                    k = m.group()
                    self.i = m.end()
                self.ws()
                if self.s[self.i] == "(":
                    st = self.i
                    self.raw_until_delim()
                    o[k] = {"$expr": k + self.s[st:self.i]}
                elif self.s[self.i] in ",}":
                    o[k] = {"$ref": k}
                else:
                    assert self.s[self.i] == ":", (k, self.s[self.i:self.i + 40])
                    self.i += 1
                    o[k] = self.value()
            self.ws()
            if self.s[self.i] == ",":
                self.i += 1

    def arr(self):
        self.i += 1
        a = []
        while True:
            self.ws()
            if self.s[self.i] == "]":
                self.i += 1
                return a
            if self.s.startswith("...", self.i):
                self.i += 3
                a.append({"$spread": self.value()})
            else:
                a.append(self.value())
            self.ws()
            if self.s[self.i] == ",":
                self.i += 1


res = {}
for var in ["tr", "ti", "tn", "ts", "tb", "th", "tx", "tg", "tf", "ty", "tk", "tw", "tC"]:
    for pat in [",%s=" % var, "let %s=" % var]:
        idx = s.find(pat, 160000)
        if 160000 < idx < 260000:
            break
    else:
        print("not found", var)
        continue
    p = P(s, idx + len(pat))
    res[var] = p.value()
json.dump(res, open(out, "w", encoding="utf-8"), indent=1, ensure_ascii=False)
print({k: (len(v) if isinstance(v, (list, dict)) else v) for k, v in res.items()})
