#!/usr/bin/env python3
"""Generate crates/ob-gui/ui/icons.slint from Material Symbols outlined SVGs.

Source: npm package @material-symbols/svg-400 (Google Material Symbols,
Apache-2.0). Download the tarball, point --src at its `outlined/` dir:

    curl -fsSL https://registry.npmjs.org/@material-symbols/svg-400/-/svg-400-0.51.0.tgz | tar -xz
    python3 scripts/gen_material_icons.py --src package/outlined

Paths are normalized to absolute M/L/C/Q/A/Z commands on the 960 grid with
the -960 y-offset folded in, so Slint renders them with viewbox 960x960.
No PNGs: every icon is a native Slint vector Path (fill = icon tint).
"""
import argparse, os, re, sys

ICONS = [
    # name, component
    ("add", "Add"), ("menu", "Menu"), ("help", "Help"), ("settings", "Settings"),
    ("computer", "Computer"), ("smart_toy", "SmartToy"), ("mic", "Mic"),
    ("close", "Close"), ("stop", "Stop"), ("arrow_upward", "ArrowUpward"),
    ("arrow_back", "ArrowBack"), ("arrow_forward", "ArrowForward"),
    ("arrow_downward", "ArrowDownward"), ("check", "Check"), ("download", "Download"),
    ("refresh", "Refresh"), ("play_arrow", "PlayArrow"), ("volume_up", "VolumeUp"),
    ("palette", "Palette"), ("info", "Info"), ("dns", "Dns"), ("lan", "Lan"),
    ("cloud", "Cloud"), ("lock", "Lock"), ("mobile", "Mobile"), ("vpn_key", "VpnKey"),
    ("tune", "Tune"), ("text_to_speech", "TextToSpeech"), ("more_vert", "MoreVert"),
    ("delete", "Delete"), ("edit", "Edit"), ("search", "Search"),
    ("chevron_right", "ChevronRight"), ("check_circle", "CheckCircle"),
    ("error", "Error"), ("warning", "Warning"), ("devices", "Devices"), ("hub", "Hub"),
    ("psychology", "Psychology"), ("list", "List"), ("sync", "Sync"),
    ("qr_code_2", "QrCode2"), ("link", "Link"), ("router", "Router"), ("pause", "Pause"),
    ("graphic_eq", "GraphicEq"), ("hearing", "Hearing"), ("attach_file", "AttachFile"),
    ("send", "Send"), ("shield", "Shield"), ("person", "Person"), ("groups", "Groups"),
    ("history", "History"), ("forum", "Forum"), ("content_copy", "ContentCopy"),
    ("public", "Public"), ("desktop_windows", "DesktopWindows"), ("cloud_done", "CloudDone"),
    ("vpn_lock", "VpnLock"), ("qr_code_scanner", "QrCodeScanner"), ("cloud_off", "CloudOff"),
    ("wifi", "Wifi"), ("language", "Language"), ("bolt", "Bolt"),
    ("record_voice_over", "RecordVoiceOver"), ("terminal", "Terminal"), ("code", "Code"),
    ("cable", "Cable"), ("power", "Power"), ("restart_alt", "RestartAlt"),
    ("update", "Update"), ("verified", "Verified"), ("extension", "Extension"),
    ("widgets", "Widgets"), ("grid_view", "GridView"), ("view_sidebar", "ViewSidebar"),
    ("dock_to_right", "DockToRight"), ("web_asset", "WebAsset"), ("monitor", "Monitor"),
    ("memory", "Memory"), ("save", "Save"), ("folder_open", "FolderOpen"),
    ("description", "Description"), ("task_alt", "TaskAlt"), ("pending", "Pending"),
    ("schedule", "Schedule"), ("download_done", "DownloadDone"), ("download_2", "Download2"),
    ("model_training", "ModelTraining"), ("dark_mode", "DarkMode"), ("light_mode", "LightMode"),
    ("star", "Star"), ("notifications", "Notifications"), ("logout", "Logout"),
    ("login", "Login"), ("waving_hand", "WavingHand"), ("podcasts", "Podcasts"),
    ("celebration", "Celebration"),
    ("bar_chart", "BarChart"), ("monitoring", "Monitoring"), ("keep", "Keep"),
    ("keyboard_arrow_down", "KeyboardArrowDown"), ("filter_list", "FilterList"), ("storefront", "Storefront"),
    ("folder", "Folder"), ("flare", "Flare"), ("more_horiz", "MoreHoriz"),
    ("open_in_new", "OpenInNew"),
    ("dock_to_left", "DockToLeft"), ("keyboard", "Keyboard"), ("auto_awesome_mosaic", "AutoAwesomeMosaic"),
    ("sentiment_satisfied", "SentimentSatisfied"), ("science", "Science"), ("swap_horiz", "SwapHoriz"),
    ("layers", "Layers"), ("storage", "Storage"), ("key", "Key"),
    ("lock_clock", "LockClock"), ("edit_note", "EditNote"), ("folder_copy", "FolderCopy"),
    ("campaign", "Campaign"), ("star_rate", "StarRate"), ("monitor_heart", "MonitorHeart"),
]

TOKEN = re.compile(r"[MmLlHhVvCcSsQqTtAaZz]|-?\d*\.?\d+(?:e[-+]?\d+)?")

def tokenize(d):
    return TOKEN.findall(d)

def normalize(d):
    """SVG path -> absolute commands, y += 960 (Material Symbols grid)."""
    toks = tokenize(d)
    i = 0
    out = []
    cmd = None
    cx = cy = 0.0
    sx = sy = 0.0
    pc2 = None  # previous cubic 2nd control
    pq = None   # previous quad control
    first_move = False

    def num():
        nonlocal i
        v = float(toks[i]); i += 1; return v

    def fmt(v):
        r = round(v, 1)
        return str(int(r)) if r == int(r) else str(r)

    def P(x, y):
        return f"{fmt(x)} {fmt(y + 960.0)}"

    while i < len(toks):
        t = toks[i]
        if t.isalpha():
            cmd = t; i += 1
            first_move = cmd in "Mm"
            if cmd in "Zz":
                out.append("Z")
                cx, cy = sx, sy
                pc2 = pq = None
                outgoing = cmd
                cmd = None
                _ = outgoing
            continue
        if cmd is None:
            raise ValueError("path starts with numbers")
        rel = cmd.islower()
        C = cmd.upper()
        if C == "M":
            x, y = num(), num()
            if rel: x += cx; y += cy
            if first_move:
                out.append(f"M{P(x, y)}"); sx, sy = x, y
            else:
                out.append(f"L{P(x, y)}")
            cx, cy = x, y; pc2 = pq = None
            first_move = False
            cmd = "l" if rel else "L"  # subsequent pairs are implicit L
        elif C == "L":
            x, y = num(), num()
            if rel: x += cx; y += cy
            out.append(f"L{P(x, y)}"); cx, cy = x, y; pc2 = pq = None
        elif C == "H":
            x = num()
            if rel: x += cx
            out.append(f"L{P(x, cy)}"); cx = x; pc2 = pq = None
        elif C == "V":
            y = num()
            if rel: y += cy
            out.append(f"L{P(cx, y)}"); cy = y; pc2 = pq = None
        elif C == "C":
            x1, y1, x2, y2, x, y = num(), num(), num(), num(), num(), num()
            if rel: x1 += cx; y1 += cy; x2 += cx; y2 += cy; x += cx; y += cy
            out.append(f"C{P(x1, y1)} {P(x2, y2)} {P(x, y)}")
            pc2 = (x2, y2); pq = None; cx, cy = x, y
        elif C == "S":
            x2, y2, x, y = num(), num(), num(), num()
            if rel: x2 += cx; y2 += cy; x += cx; y += cy
            qx, qy = (2 * cx - pc2[0], 2 * cy - pc2[1]) if pc2 else (cx, cy)
            out.append(f"C{P(qx, qy)} {P(x2, y2)} {P(x, y)}")
            pc2 = (x2, y2); pq = None; cx, cy = x, y
        elif C == "Q":
            x1, y1, x, y = num(), num(), num(), num()
            if rel: x1 += cx; y1 += cy; x += cx; y += cy
            out.append(f"Q{P(x1, y1)} {P(x, y)}")
            pq = (x1, y1); pc2 = None; cx, cy = x, y
        elif C == "T":
            x, y = num(), num()
            if rel: x += cx; y += cy
            qx, qy = (2 * cx - pq[0], 2 * cy - pq[1]) if pq else (cx, cy)
            out.append(f"Q{P(qx, qy)} {P(x, y)}")
            pq = (qx, qy); pc2 = None; cx, cy = x, y
        elif C == "A":
            rx, ry, rot, large, sweep, x, y = num(), num(), num(), num(), num(), num(), num()
            if rel: x += cx; y += cy
            out.append(f"A{fmt(rx)} {fmt(ry)} {fmt(rot)} {fmt(large)} {fmt(sweep)} {P(x, y)}")
            pc2 = pq = None; cx, cy = x, y
        else:
            raise ValueError(f"bad cmd {cmd}")
    return "".join(out)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", required=True, help="dir with outlined/*.svg")
    ap.add_argument("--out", default=os.path.join(os.path.dirname(__file__), "..",
                    "crates/ob-gui/ui/icons.slint"))
    a = ap.parse_args()
    lines = [
        "// GENERATED by scripts/gen_material_icons.py — do not edit by hand.",
        "// Material Symbols Outlined (Google, Apache-2.0; npm @material-symbols/svg-400),",
        "// normalized to absolute paths on a 960x960 grid. Native Slint vectors, no PNGs.",
        "// Usage: <IconName { width: 20px; height: 20px; tint: #eee; }>",
        "",
    ]
    missing = []
    for name, comp in ICONS:
        path = os.path.join(a.src, name + ".svg")
        if not os.path.exists(path):
            missing.append(name); continue
        svg = open(path).read()
        m = re.search(r'<path d="([^"]+)"', svg)
        if not m:
            missing.append(name + "(no path)"); continue
        cmds = normalize(m.group(1))
        lines.append(f"export component Icon{comp} inherits Rectangle {{")
        lines.append("    in property <color> tint: #eeeeF2;")
        lines.append("    width: 20px; height: 20px;")
        lines.append("    Path {")
        lines.append("        width: 100%; height: 100%;")
        lines.append("        viewbox-width: 960; viewbox-height: 960;")
        lines.append(f'        commands: "{cmds}";')
        lines.append("        fill: root.tint;")
        lines.append("    }")
        lines.append("}")
        lines.append("")
    # name dispatcher: <Icon { name: "mic"; size: 20px; tint: #eee; }>
    lines.append("// Dispatcher — pick by Material Symbols name.")
    lines.append("export component Icon inherits Rectangle {")
    lines.append('    in property <string> name: "add";')
    lines.append("    in property <color> tint: #eeeeF2;")
    lines.append("    in property <length> size: 20px;")
    lines.append("    width: root.size; height: root.size;")
    for name, comp in ICONS:
        lines.append(f'    if root.name == "{name}": Icon{comp} {{ width: root.size; height: root.size; tint: root.tint; }}')
    lines.append("}")
    lines.append("")
    with open(a.out, "w") as f:
        f.write("\n".join(lines))
    print(f"wrote {a.out} ({len(ICONS)-len(missing)} icons)")
    if missing:
        print("MISSING:", ", ".join(missing), file=sys.stderr)

if __name__ == "__main__":
    main()
