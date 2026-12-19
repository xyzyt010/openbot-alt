#!/usr/bin/env python3
"""Generate crates/ob-gui/ui/brands.slint from official brand marks.

Sources (all permissively licensed; see NOTICE):
  - @lobehub/icons-static-svg (MIT) monochrome marks for AI harnesses
  - simple-icons (CC0) Tailscale mark
  - T3 Code logo from pingdotgg/t3code (apps/docs/public/logo.svg)
  - OpenTunnel mark drawn natively from the opentunnel.xyz og art (blind
    relay: two converging tunnel chevrons) since no standalone SVG mark ships
    with the project.

Every mark is a native Slint Path (no PNGs, no icon fonts) rendered as a crisp
white/brand-coloured glyph on a rounded brand tile.
"""
import argparse, os, re, sys

NUM = re.compile(r"[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?")

class Scanner:
    def __init__(self, d): self.d = d; self.i = 0; self.n = len(d)
    def skip(self):
        while self.i < self.n and self.d[self.i] in " ,\t\r\n": self.i += 1
    def at_end(self):
        self.skip(); return self.i >= self.n
    def peek_alpha(self):
        self.skip()
        return self.i < self.n and self.d[self.i].isalpha()
    def has_num(self):
        self.skip()
        if self.i >= self.n: return False
        c = self.d[self.i]
        return c.isdigit() or c in "+-."
    def num(self):
        self.skip()
        m = NUM.match(self.d, self.i)
        if not m: raise ValueError(f"expected number at {self.i}: {self.d[self.i:self.i+12]!r}")
        self.i = m.end(); return float(m.group(0))
    def flag(self):
        self.skip()
        c = self.d[self.i]; self.i += 1
        if c not in "01": raise ValueError(f"bad arc flag {c!r}")
        return 1 if c == "1" else 0
    def cmd(self):
        self.skip(); c = self.d[self.i]; self.i += 1; return c

def normalize(d, dy=0.0):
    sc = Scanner(d); out = []
    cmd = None; cx = cy = sx = sy = 0.0; pc2 = None; pq = None
    def fmt(v):
        r = round(v + 0.0, 2)
        r = round(r, 2)
        return str(int(r)) if r == int(r) else str(r)
    def P(x, y): return f"{fmt(x)} {fmt(y + dy)}"
    while not sc.at_end():
        if sc.peek_alpha():
            cmd = sc.cmd()
            if cmd in "Zz":
                out.append("Z"); cx, cy = sx, sy; pc2 = pq = None; cmd = None
            continue
        if cmd is None: raise ValueError("path starts with numbers")
        if not sc.has_num():
            continue
        rel = cmd.islower(); C = cmd.upper()
        if C == "M":
            x, y = sc.num(), sc.num()
            if rel: x += cx; y += cy
            out.append(f"M{P(x,y)}"); sx, sy = x, y; cx, cy = x, y; pc2 = pq = None
            cmd = "l" if rel else "L"
        elif C == "L":
            x, y = sc.num(), sc.num()
            if rel: x += cx; y += cy
            out.append(f"L{P(x,y)}"); cx, cy = x, y; pc2 = pq = None
        elif C == "H":
            x = sc.num()
            if rel: x += cx
            out.append(f"L{P(x,cy)}"); cx = x; pc2 = pq = None
        elif C == "V":
            y = sc.num()
            if rel: y += cy
            out.append(f"L{P(cx,y)}"); cy = y; pc2 = pq = None
        elif C == "C":
            x1,y1,x2,y2,x,y = sc.num(),sc.num(),sc.num(),sc.num(),sc.num(),sc.num()
            if rel: x1+=cx; y1+=cy; x2+=cx; y2+=cy; x+=cx; y+=cy
            out.append(f"C{P(x1,y1)} {P(x2,y2)} {P(x,y)}"); pc2=(x2,y2); pq=None; cx,cy=x,y
        elif C == "S":
            x2,y2,x,y = sc.num(),sc.num(),sc.num(),sc.num()
            if rel: x2+=cx; y2+=cy; x+=cx; y+=cy
            qx,qy = (2*cx-pc2[0], 2*cy-pc2[1]) if pc2 else (cx,cy)
            out.append(f"C{P(qx,qy)} {P(x2,y2)} {P(x,y)}"); pc2=(x2,y2); pq=None; cx,cy=x,y
        elif C == "Q":
            x1,y1,x,y = sc.num(),sc.num(),sc.num(),sc.num()
            if rel: x1+=cx; y1+=cy; x+=cx; y+=cy
            out.append(f"Q{P(x1,y1)} {P(x,y)}"); pq=(x1,y1); pc2=None; cx,cy=x,y
        elif C == "T":
            x,y = sc.num(),sc.num()
            if rel: x+=cx; y+=cy
            qx,qy = (2*cx-pq[0], 2*cy-pq[1]) if pq else (cx,cy)
            out.append(f"Q{P(qx,qy)} {P(x,y)}"); pq=(qx,qy); pc2=None; cx,cy=x,y
        elif C == "A":
            rx,ry,rot = sc.num(),sc.num(),sc.num()
            large, sweep = sc.flag(), sc.flag()
            x,y = sc.num(),sc.num()
            if rel: x+=cx; y+=cy
            out.append(f"A{fmt(rx)} {fmt(ry)} {fmt(rot)} {large} {sweep} {P(x,y)}"); pc2=pq=None; cx,cy=x,y
        else: raise ValueError(f"bad cmd {cmd}")
    return "".join(out)

# id, lobe file (or special), tile bg, glyph fg, tile border optional
BRANDS = [
    ("claude",       "lobe:claude.svg",         "#D97757", "#FFFFFF", None),
    ("codex",        "lobe:codex.svg",          "#1F1F24", "#FFFFFF", "#34343D"),
    ("opencode",     "lobe:opencode.svg",       "#27272B", "#FFFFFF", "#3C3C45"),
    ("pi",           "lobe:pi.svg",             "#0F766E", "#FFFFFF", None),
    ("grok",         "lobe:grok.svg",           "#141418", "#FFFFFF", "#34343D"),
    ("muse",         "lobe:muse.svg",           "#0866FF", "#FFFFFF", None),
    ("deepseek",     "lobe:deepseek.svg",       "#4D6BFE", "#FFFFFF", None),
    ("openrouter",   "lobe:openrouter.svg",     "#17170F", "#C8FF00", "#3E3E20"),
    ("inception",    "lobe:inception.svg",      "#0EA5E9", "#FFFFFF", None),
    ("antigravity",  "lobe:antigravity.svg",    "#1A73E8", "#FFFFFF", None),
    ("cursor",       "lobe:cursor.svg",         "#18181C", "#FFFFFF", "#35353E"),
    ("cline",        "lobe:cline.svg",          "#5B5FEF", "#FFFFFF", None),
    ("kimi",         "lobe:kimi.svg",           "#1783FF", "#FFFFFF", None),
    ("devin",        "lobe:devin.svg",          "#3F5BEF", "#FFFFFF", None),
    ("copilot",      "lobe:copilot.svg",        "#6E40C9", "#FFFFFF", None),
    ("mistral",      "lobe:mistral.svg",        "#FF7000", "#FFFFFF", None),
    ("hermes",       "lobe:hermesagent.svg",    "#A9790B", "#FFFFFF", None),
    ("t3code",       "t3",                      "#EA580C", "#FFFFFF", None),
    ("ollama",       "lobe:ollama.svg",         "#17171A", "#FFFFFF", "#35353E"),
    ("lmstudio",     "lobe:lmstudio.svg",       "#0E9F6E", "#FFFFFF", None),
    ("cloudflare",   "lobe:cloudflare.svg",     "#F38020", "#FFFFFF", None),
    ("tailscale",    "simple:tailscale.svg",    "#141418", "#FFFFFF", "#34343D"),
    ("opentunnel",   "opentunnel",              "#1C0B08", "#FF4B3E", "#5B2018"),
]

def svg_paths(text):
    paths = re.findall(r'<path[^>]*\sd="([^"]+)"', text)
    if not paths: raise ValueError("no path")
    vb = re.search(r'viewBox="([^"]+)"', text)
    vx, vy, vw, vh = [float(x) for x in vb.group(1).split()] if vb else (0.0, 0.0, 24.0, 24.0)
    evenodd = 'fill-rule="evenodd"' in text or 'fill-rule="evenodd"' in text
    return paths, (vx, vy, vw, vh), evenodd

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lobe", required=True)
    ap.add_argument("--simple", required=True)
    ap.add_argument("--t3", required=True)
    ap.add_argument("--out", default=os.path.join(os.path.dirname(__file__), "..", "crates/ob-gui/ui/brands.slint"))
    a = ap.parse_args()
    L = []
    L += ["// GENERATED by scripts/gen_brand_icons.py — do not edit by hand.",
          "// Official brand marks: @lobehub/icons-static-svg (MIT), Simple Icons (CC0),",
          "// T3 Code (pingdotgg/t3code). Native Slint Paths on 24-unit tiles; no PNGs.",
          ""]
    glyph_defs = []
    for bid, src, bg, fg, border in BRANDS:
        evenodd = False
        if src.startswith("lobe:"):
            text = open(os.path.join(a.lobe, src.split(":",1)[1])).read()
            paths, vb, evenodd = svg_paths(text)
            cmds = " ".join(normalize(p, 0.0) for p in paths)
        elif src.startswith("simple:"):
            text = open(os.path.join(a.simple, src.split(":",1)[1])).read()
            paths, vb, evenodd = svg_paths(text)
            cmds = " ".join(normalize(p, 0.0) for p in paths)
        elif src == "t3":
            text = open(a.t3).read()
            paths, vb, evenodd = svg_paths(text)
            cmds = " ".join(normalize(p, 0.0) for p in paths)
        elif src == "opentunnel":
            vb = (0.0, 0.0, 24.0, 24.0)
            # Blind relay: three converging chevrons (tunnel perspective).
            cmds = ("M2 5.2 L8.4 12 L2 18.8 L5.6 18.8 L12 12 L5.6 5.2 Z "
                    "M9.4 5.2 L15.8 12 L9.4 18.8 L13 18.8 L19.4 12 L13 5.2 Z "
                    "M16.8 5.2 L21.6 12 L16.8 18.8 L19.6 18.8 L24 12 L19.6 5.2 Z")
            evenodd = False
        else:
            raise ValueError(src)
        comp = "BrandGlyph" + "".join(w.capitalize() for w in re.split(r"[-_]", bid))
        vx, vy, vw, vh = vb
        glyph_defs.append((bid, comp, cmds, vx, vy, vw, vh, evenodd))
        L += [f"export component {comp} inherits Rectangle {{",
              "    in property <color> tint: #ffffff;",
              "    width: 24px; height: 24px;",
              "    Path {",
              "        width: 100%; height: 100%;",
              f"        viewbox-x: {vx}; viewbox-y: {vy}; viewbox-width: {vw}; viewbox-height: {vh};",
              f'        commands: "{cmds}";',
              "        fill: root.tint;",
              f"        fill-rule: {'evenodd' if evenodd else 'nonzero'};",
              "    }",
              "}", ""]
    # BrandGlyph dispatcher
    L += ["export component BrandGlyph inherits Rectangle {",
          '    in property <string> name: "";',
          "    in property <color> tint: #ffffff;",
          "    in property <length> size: 24px;",
          "    width: root.size; height: root.size;"]
    for bid, comp, *_ in glyph_defs:
        L.append(f'    if root.name == "{bid}": {comp} {{ width: root.size; height: root.size; tint: root.tint; }}')
    for alias, target in [("claude-code", "claude"), ("grok-cli", "grok"), ("gemini", "antigravity")]:
        comp = next(c for b, c, *_ in glyph_defs if b == target)
        L.append(f'    if root.name == "{alias}": {comp} {{ width: root.size; height: root.size; tint: root.tint; }}')
    L += ["}", ""]
    # BrandTile
    def color_expr(idx):
        expr = "#27272B"
        for bid, _src, bg, fg, border in reversed(BRANDS):
            expr = f'(root.id == "{bid}" ? {bg} : {expr})'
        return expr
    def fg_expr():
        expr = "#FFFFFF"
        for bid, _src, bg, fg, border in reversed(BRANDS):
            expr = f'(root.id == "{bid}" ? {fg} : {expr})'
        return expr
    def border_expr():
        expr = "transparent"
        for bid, _src, bg, fg, border in reversed(BRANDS):
            if border: expr = f'(root.id == "{bid}" ? {border} : {expr})'
        return expr
    def bg_expr():
        expr = "#27272B"
        for bid, _src, bg, fg, border in reversed(BRANDS):
            expr = f'(root.id == "{bid}" ? {bg} : {expr})'
        return expr
    L += ["// Rounded brand tile + official mark. Use box=24..44px, glyph≈55% of box.",
          "export component BrandTile inherits Rectangle {",
          '    in property <string> id: "";',
          "    in property <length> box: 28px;",
          "    in property <length> glyph: 16px;",
          "    in property <bool> plain: false;",
          "    width: root.box; height: root.box;",
          f"    property <color> tile-bg: {bg_expr()};",
          f"    property <color> glyph-fg: {fg_expr()};",
          f"    property <color> tile-border: {border_expr()};",
          "    if !root.plain: Rectangle {",
          "        width: 100%; height: 100%;",
          "        border-radius: root.box * 0.29;",
          "        background: root.tile-bg;",
          "        border-color: root.tile-border;",
          "        border-width: 1px;",
          "        BrandGlyph {",
          "            x: (parent.width - root.glyph) / 2; y: (parent.height - root.glyph) / 2;",
          "            width: root.glyph; height: root.glyph;",
          "            name: root.id; tint: root.glyph-fg;",
          "        }",
          "    }",
          "    if root.plain: BrandGlyph {",
          "        x: (parent.width - root.glyph) / 2; y: (parent.height - root.glyph) / 2;",
          "        width: root.glyph; height: root.glyph;",
          "        name: root.id; tint: root.glyph-fg;",
          "    }",
          "}", ""]
    open(a.out, "w").write("\n".join(L))
    print(f"wrote {a.out} ({len(glyph_defs)} brands)")

if __name__ == "__main__":
    main()
