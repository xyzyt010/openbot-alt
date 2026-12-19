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
    # Navigation / chrome
    ("menu", "Menu"), ("close", "Close"), ("add", "Add"), ("remove", "Remove"),
    ("search", "Search"), ("settings", "Settings"), ("help", "Help"), ("info", "Info"),
    ("more_horiz", "MoreHoriz"), ("more_vert", "MoreVert"), ("filter_list", "FilterList"),
    ("tune", "Tune"), ("keyboard_arrow_down", "KeyboardArrowDown"), ("keyboard_arrow_up", "KeyboardArrowUp"),
    ("chevron_right", "ChevronRight"), ("chevron_left", "ChevronLeft"), ("arrow_back", "ArrowBack"),
    ("arrow_forward", "ArrowForward"), ("arrow_upward", "ArrowUpward"), ("arrow_downward", "ArrowDownward"),
    ("open_in_new", "OpenInNew"), ("fullscreen", "Fullscreen"), ("open_in_full", "OpenInFull"),
    ("dock_to_left", "DockToLeft"), ("dock_to_right", "DockToRight"), ("view_sidebar", "ViewSidebar"),
    ("keep", "Keep"), ("drag_indicator", "DragIndicator"), ("mouse", "Mouse"), ("touch_app", "TouchApp"),
    # Pages / rail
    ("chat_bubble", "ChatBubble"), ("forum", "Forum"), ("comment", "Comment"),
    ("space_dashboard", "SpaceDashboard"), ("dashboard", "Dashboard"), ("hub", "Hub"),
    ("account_tree", "AccountTree"), ("task_alt", "TaskAlt"), ("folder", "Folder"),
    ("folder_open", "FolderOpen"), ("folder_copy", "FolderCopy"), ("monitoring", "Monitoring"),
    ("bar_chart", "BarChart"), ("storefront", "Storefront"), ("extension", "Extension"),
    ("widgets", "Widgets"), ("grid_view", "GridView"), ("list", "List"), ("sort", "Sort"),
    ("smart_toy", "SmartToy"), ("robot", "Robot"), ("person", "Person"), ("groups", "Groups"),
    # Chat / composer
    ("send", "Send"), ("attach_file", "AttachFile"), ("mic", "Mic"), ("mic_off", "MicOff"),
    ("graphic_eq", "GraphicEq"), ("hearing", "Hearing"), ("volume_up", "VolumeUp"),
    ("volume_off", "VolumeOff"), ("record_voice_over", "RecordVoiceOver"), ("text_to_speech", "TextToSpeech"),
    ("play_arrow", "PlayArrow"), ("stop", "Stop"), ("stop_circle", "StopCircle"), ("pause", "Pause"),
    ("content_copy", "ContentCopy"), ("delete", "Delete"), ("edit", "Edit"), ("edit_note", "EditNote"),
    ("star", "Star"), ("favorite", "Favorite"), ("bolt", "Bolt"), ("flare", "Flare"),
    ("psychology", "Psychology"), ("auto_awesome_mosaic", "AutoAwesomeMosaic"), ("auto_awesome_motion", "AutoAwesomeMotion"),
    # Status
    ("check", "Check"), ("check_circle", "CheckCircle"), ("radio_button_unchecked", "RadioButtonUnchecked"),
    ("error", "Error"), ("warning", "Warning"), ("verified", "Verified"), ("verified_user", "VerifiedUser"),
    ("pending", "Pending"), ("schedule", "Schedule"), ("history", "History"), ("timer", "Timer"),
    ("sync", "Sync"), ("refresh", "Refresh"), ("autorenew", "Autorenew"), ("cached", "Cached"),
    ("progress_activity", "ProgressActivity"), ("published_with_changes", "PublishedWithChanges"),
    ("download", "Download"), ("download_done", "DownloadDone"), ("download_2", "Download2"),
    ("update", "Update"), ("restart_alt", "RestartAlt"), ("power", "Power"),
    # Auth / providers
    ("login", "Login"), ("logout", "Logout"), ("key", "Key"), ("link", "Link"),
    ("lock", "Lock"), ("shield", "Shield"), ("security", "Security"), ("encrypted", "Encrypted"),
    ("password", "Password"), ("fingerprint", "Fingerprint"), ("verified_user", "VerifiedUser2"),
    ("api", "Api"), ("terminal", "Terminal"), ("code", "Code"), ("science", "Science"), ("language", "Language"),
    # Network / pairing
    ("qr_code", "QrCode"), ("qr_code_2", "QrCode2"), ("qr_code_scanner", "QrCodeScanner"),
    ("devices", "Devices"), ("mobile", "Mobile"), ("tablet", "Tablet"), ("computer", "Computer"),
    ("desktop_windows", "DesktopWindows"), ("cloud", "Cloud"), ("cloud_done", "CloudDone"), ("cloud_off", "CloudOff"),
    ("vpn_lock", "VpnLock"), ("vpn_key", "VpnKey"), ("lan", "Lan"), ("dns", "Dns"), ("router", "Router"),
    ("public", "Public"), ("wifi", "Wifi"), ("cable", "Cable"), ("podcasts", "Podcasts"), ("campaign", "Campaign"),
    # Settings
    ("palette", "Palette"), ("dark_mode", "DarkMode"), ("light_mode", "LightMode"),
    ("notifications", "Notifications"), ("keyboard", "Keyboard"), ("memory", "Memory"),
    ("storage", "Storage"), ("save", "Save"), ("description", "Description"), ("article", "Article"),
    ("lightbulb", "Lightbulb"), ("rocket_launch", "RocketLaunch"), ("waving_hand", "WavingHand"),
    ("mood", "Mood"), ("sentiment_satisfied", "SentimentSatisfied"), ("face", "Face"),
    ("workspace_premium", "WorkspacePremium"), ("layers", "Layers"), ("diamond", "Diamond"),
    ("swap_horiz", "SwapHoriz"), ("flag", "Flag"), ("label", "Label"), ("sell", "Sell"),
    ("category", "Category"), ("cleaning_services", "CleaningServices"), ("lock_clock", "LockClock"),
    ("my_location", "MyLocation"), ("chart", "Chart"), ("quick_reference", "QuickReference"),
    ("model_training", "ModelTraining"), ("widgets_outlined", "WidgetsOutlined"), ("celebration", "Celebration"),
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
    seen = {}
    icons = []
    for name, comp in ICONS:
        if comp in seen:
            comp = comp + "Alt"
        seen[comp] = True
        icons.append((name, comp))
    def emit_comp(comp, cmds):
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
    available = []
    for name, comp in icons:
        path = os.path.join(a.src, name + ".svg")
        if not os.path.exists(path):
            missing.append(name); continue
        svg = open(path).read()
        m = re.search(r'<path d="([^"]+)"', svg)
        if not m:
            missing.append(name + "(no path)"); continue
        cmds = normalize(m.group(1))
        emit_comp(comp, cmds)
        fill_path = os.path.join(a.src, name + "-fill.svg")
        has_fill = os.path.exists(fill_path)
        if has_fill:
            fm = re.search(r'<path d="([^"]+)"', open(fill_path).read())
            if fm:
                emit_comp(comp + "Fill", normalize(fm.group(1)))
            else:
                has_fill = False
        available.append((name, comp, has_fill))
    # name dispatcher: <Icon { name: "mic"; size: 20px; tint: #eee; filled: true; }>
    lines.append("// Dispatcher — pick by Material Symbols name.")
    lines.append("export component Icon inherits Rectangle {")
    lines.append('    in property <string> name: "add";')
    lines.append("    in property <color> tint: #eeeeF2;")
    lines.append("    in property <length> size: 20px;")
    lines.append("    in property <bool> filled: false;")
    lines.append("    width: root.size; height: root.size;")
    for name, comp, has_fill in available:
        if has_fill:
            lines.append(f'    if root.name == "{name}" && !root.filled: Icon{comp} {{ width: root.size; height: root.size; tint: root.tint; }}')
            lines.append(f'    if root.name == "{name}" && root.filled: Icon{comp}Fill {{ width: root.size; height: root.size; tint: root.tint; }}')
        else:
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
