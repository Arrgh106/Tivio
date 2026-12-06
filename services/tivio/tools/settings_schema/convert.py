"""Convert the parsed dashboard definitions (defs.json, from parse_defs.py)
into Tivio's settings schema (tv.json, mobile.json, languages.json).

Usage: python -I convert.py <defs.json> <de.json> <out_dir>

German texts come from de.json (English text -> German text). Texts without
a translation are written to <out_dir>/de_todo.json and the run fails, so
the schema never ships English labels as German ones. Reads and writes local
files only."""
import json, re, sys

defs_path, de_path, out_dir = sys.argv[1], sys.argv[2], sys.argv[3]
d = json.load(open(defs_path, encoding="utf-8"))
de = json.load(open(de_path, encoding="utf-8"))
missing = set()


def tr(text):
    if text is None or text == "":
        return None
    if text in de:
        return de[text]
    missing.add(text)
    return None


def num(v):
    if isinstance(v, dict) and "$expr" in v:
        e = v["$expr"]
        if re.fullmatch(r"-?0x[0-9a-fA-F]+", e):
            return int(e, 16)
        if re.fullmatch(r"-?\d*\.\d+", e):
            return float(e)
        raise ValueError(e)
    return v


# Tivio has no plugins (migration 26): the dashboard's plugin field
# (runtime options "plugins"), its source option ENABLED_PLUGINS_ONLY and
# conditions on it are left out, and two help texts that mention plugins
# are replaced (English source text -> Tivio's English text; de.json has the
# German one).
PLUGINS_ONLY = "ENABLED_PLUGINS_ONLY"
REPLACED_EN = {
    "Auto-play can use both installed addons and enabled plugins.":
        "Auto-play can use every available source.",
    "Full settings, layout controls, catalog order, collections, plug-ins, and diagnostics.":
        "Full settings, layout controls, catalog order, collections, and diagnostics.",
    "Full settings, layout controls, catalog order, collections, plugins, and diagnostics.":
        "Full settings, layout controls, catalog order, collections, and diagnostics.",
    # Tivio instead of Nuvio (clear cut, 2026-12-06): the apps' own names.
    # The stored values (NUVIO, NUVIO_SYNC) stay as the apps store them.
    "Nuvio Library": "Tivio Library",
    "Nuvio Sync": "Tivio Sync",
    "Nuvio Focus Scrolling": "Tivio Focus Scrolling",
    "Use Nuvio's custom global focus scroll animation and positioning.":
        "Use Tivio's custom global focus scroll animation and positioning.",
}


def en(text):
    return REPLACED_EN.get(text, text)


def visible(expr):
    """`e=>!!e("f","k",!1)&&"V"===e(...)` -> list of conditions."""
    body = expr.split("=>", 1)[1]
    conds = []
    for term in body.split("&&"):
        term = term.strip()
        m = re.fullmatch(r'!!e\("(\w+)","(\w+)",(!0|!1|"[^"]*")\)', term)
        if m:
            conds.append({"path": f"{m[1]}.{m[2]}", "op": "truthy", "default": lit(m[3])})
            continue
        m = re.fullmatch(r'"([^"]*)"(===|!==)e\("(\w+)","(\w+)",(!0|!1|"[^"]*")\)', term)
        if m:
            if m[1] != PLUGINS_ONLY:
                conds.append({"path": f"{m[3]}.{m[4]}", "op": "eq" if m[2] == "===" else "ne",
                              "value": m[1], "default": lit(m[5])})
            continue
        raise ValueError(term)
    return conds


def lit(s):
    return {"!0": True, "!1": False}.get(s, s.strip('"') if s.startswith('"') else s)


# Feature storage (dashboard: tb/th/tx for mobile; TV stores typed entries).
PAYLOAD = {k: v["defaultValue"] for k, v in d["tx"].items()}
RAW = {"notifications_settings"}


def storage(platform, feature):
    if platform == "mobile":
        if feature in PAYLOAD:
            return "payload"
        if feature in RAW:
            return "raw"
    return "typed"


def excluded_sets(platform):
    src = d["ts"] if platform == "tv" else d["tg"]
    out = {}
    for f, v in src.items():
        e = v["$expr"] if isinstance(v, dict) else None
        out[f] = set(re.findall(r'"([^"]+)"', e)) if e else set()
    return out


def spread(expr, platform):
    """The 9 generated field lists (read from the bundle, see report)."""
    arr_src = expr[:expr.index("].map(") + 1]
    rows = json.loads(arr_src.replace("!0", "true").replace("!1", "false"))
    fields = []
    for row in rows:
        key, title = row[0], row[1]
        f = {"key": key, "type": "boolean", "control": "toggle", "title": title}
        if "card_depth" in expr and "layout_settings" in expr:
            f.update(feature="layout_settings", description=f"Apply card depth to {title.lower()}.", defaultValue=True,
                     visibleWhen='e=>!!e("layout_settings","card_depth_enabled",!1)')
        elif "card_depth_style_settings_payload" in expr:
            f.update(feature="card_depth_style_settings_payload", description=f"Apply card depth to {title.lower()}.",
                     defaultValue=True, visibleWhen='e=>!!e("card_depth_style_settings_payload","enabled",!1)')
        elif "tmdb_settings" in expr:
            f.update(feature="tmdb_settings", defaultValue=True)
            if len(row) > 2:
                f["description"] = row[2]
        elif "mdblist_settings" in expr:
            f.update(feature="mdblist_settings", defaultValue=True)
            if len(row) > 2:
                f["description"] = row[2]
        elif "map_dv7_to_hevc" in expr:
            f.update(feature="player_settings", description=row[2], defaultValue=False,
                     visibleWhen='e=>"Libmpv"!==e("player_settings","android_playback_engine","Auto")')
        elif "ios_extended_dynamic_range_enabled" in expr:
            f.update(feature="player_settings", defaultValue=row[2])
            if row[3]:
                f["onChangeAlso"] = {"$ref": "tk"}
        elif "ios_brightness" in expr:
            f.update(feature="player_settings", type="int", control="slider", defaultValue=0, min=-50, max=50, step=1)
        else:
            raise ValueError(expr[:80])
        fields.append(f)
    return fields


def options(raw, field):
    if isinstance(raw, dict) and raw.get("$ref") == "tr":
        raw = d["tr"]
    elif isinstance(raw, dict) and raw.get("$ref") == "tf":
        raw = d["tf"]
    elif isinstance(raw, dict) and "$expr" in raw:
        e = raw["$expr"]
        if e.startswith('["Auto","Bt2390"'):
            vals = json.loads(e[:e.index("].map") + 1])
            raw = [{"value": v, "label": "BT.2390" if v == "Bt2390" else v} for v in vals]
        elif e.startswith('[["Auto","Auto"],["Srgb"'):
            raw = [{"value": a, "label": b} for a, b in json.loads(e[:e.index("].map") + 1])]
        else:
            raise ValueError(e)
    out = []
    for o in raw:
        if "$spread" in o:
            e = o["$spread"]["$expr"]
            assert e.startswith("[1,2,3,4,5,6,7,8,9,10,15,20,25,30].map"), e
            for v in json.loads(e[:e.index("].map") + 1]):
                out.append({"value": v, "label": f"{v}s"})
            continue
        out.append({k: num(v) for k, v in o.items()})
    res = []
    for o in out:
        if o["value"] == PLUGINS_ONLY:
            continue
        opt = {"value": o["value"], "label_en": en(o["label"]), "label_de": tr(en(o["label"])) if not re.fullmatch(r"\d+s", str(o["label"])) else o["label"].replace("s", " s")}
        if o.get("description"):
            opt["help_en"] = en(o["description"])
            opt["help_de"] = tr(en(o["description"]))
        if o.get("color"):
            opt["color"] = o["color"]
        if o.get("supporterOnly"):
            opt["supporter_only"] = True
        res.append(opt)
    return res


CAT_IDS = {
    "tv": {"appearance": "darstellung", "experience": "erlebnis", "layout": "layout", "playback": "wiedergabe",
           "integrations": "integrationen", "advanced": "erweitert"},
    "mobile": {"layout": "layout", "playback": "wiedergabe", "streams": "streams", "content": "inhalte",
               "integrations": "integrationen", "trakt": "trakt", "notifications": "benachrichtigungen"},
}
TYPE_OF = {"toggle": "bool", "swatches": "choice", "segmented": "choice", "select": "choice", "language": "choice",
           "slider": None, "number": None, "text": "text", "textarea": "text", "json": "json",
           "fusion_badge_rules": "json", "color": "color", "secret": "secret", "multiselect": "multi"}
WIDGET_OF = {"toggle": "toggle", "swatches": "swatches", "segmented": "tiles", "select": "select", "language": "select",
             "slider": "slider", "number": "number", "text": "text", "textarea": "textarea", "json": "textarea",
             "fusion_badge_rules": "textarea", "color": "color", "secret": "secret", "multiselect": "checkboxes"}


def convert_field(f, platform, excluded, stats):
    feature, key = f["feature"], f["key"]
    control = f["control"]
    out = {"path": f"{feature}.{key}", "storage": storage(platform, feature), "blob_type": f["type"]}
    typ = TYPE_OF[control]
    if typ is None:
        typ = "int" if f["type"] in ("int", "long") else "float"
    out["type"] = typ
    out["widget"] = WIDGET_OF[control]
    out["label_en"] = en(f["title"])
    out["label_de"] = tr(en(f["title"]))
    if f.get("description"):
        out["help_en"] = en(f["description"])
        out["help_de"] = tr(en(f["description"]))
    default = num(f.get("defaultValue"))
    out["default"] = default
    for k in ("min", "max", "step"):
        if k in f:
            out[k] = num(f[k])
    if f.get("unit"):
        out["unit"] = f["unit"]
    if "options" in f:
        out["options"] = options(f["options"], f)
    if control == "language":
        if f.get("tmdbLanguages"):
            out["options_ref"] = "languages_tmdb"
        else:
            out["options_ref"] = "languages"
        if f.get("includeAudioSpecials"):
            out["options_extra"] = "audio_specials"
        if default == "":
            out["options_empty"] = True
    if typ == "text":
        out["maxlen"] = 4000 if control == "textarea" else 500
    if typ == "json":
        out["maxlen"] = 65536
        out["json_store"] = "value" if out["storage"] == "payload" else "string"
        if control == "fusion_badge_rules":
            out["note_en"] = "The dashboard imports these rules from a URL; Tivio shows the stored JSON for editing."
            out["note_de"] = "Das Dashboard lädt diese Regeln über eine Adresse; Tivio zeigt das gespeicherte JSON zum Bearbeiten."
    if f.get("runtimeOptions"):
        out["runtime_options"] = f["runtimeOptions"]
    if "visibleWhen" in f:
        vw = f["visibleWhen"]
        out["visible_when"] = visible(vw["$expr"] if isinstance(vw, dict) else vw)
    if "validate" in f:
        e = f["validate"]["$expr"]
        out["validate"] = "regex" if "RegExp" in e else "days_cap"
    if f.get("advanced"):
        out["advanced"] = True
    also = f.get("onChangeAlso")
    if also is not None:
        if isinstance(also, dict) and also.get("$ref") == "tk":
            also = d["tk"]
        if isinstance(also, list):
            if also:
                out["also"] = [{"path": f"{a['feature']}.{a['key']}", "blob_type": a["type"], "value": a["value"]} for a in also]
        elif "heightDp" in also["$expr"]:
            out["also_scaled"] = {"path": "poster_card_style_settings_payload.heightDp", "blob_type": "int", "factor": 1.5}
        elif "ty[e]" in also["$expr"]:
            out["also_by_value"] = {
                preset: [{"path": f"player_settings.{k}", "blob_type": "boolean" if isinstance(v, bool) else "string", "value": v}
                         for k, v in vals.items()]
                for preset, vals in d["ty"].items()
            }
        else:
            raise ValueError(also)
    if key in excluded.get(feature, set()):
        out["readonly"] = True
        stats["excluded"].append(out["path"])
    return out


def convert(platform, var):
    excluded = excluded_sets(platform)
    stats = {"excluded": [], "fields": 0}
    cats = []
    for sec in d[var]:
        groups = []
        for g in sec["groups"]:
            fields = []
            for f in g["fields"]:
                if f.get("runtimeOptions") == "plugins":
                    continue
                if "$spread" in f:
                    sp = f["$spread"]
                    sp = sp[0] if isinstance(sp, list) else sp
                    for sf in spread(sp["$expr"], platform):
                        fields.append(convert_field(sf, platform, excluded, stats))
                else:
                    fields.append(convert_field(f, platform, excluded, stats))
            stats["fields"] += len(fields)
            groups.append({"label_en": g["title"], "label_de": tr(g["title"]), "help_en": g.get("description"),
                           "help_de": tr(g.get("description")), "fields": fields})
        cats.append({"id": CAT_IDS[platform][sec["key"]], "label_en": sec["title"], "label_de": tr(sec["title"]),
                     "help_en": sec.get("subtitle"), "help_de": tr(sec.get("subtitle")), "groups": groups})
    schema = {"platform": platform, "default_version": 1 if platform == "tv" else 3, "categories": cats}
    schema["payload_defaults"] = PAYLOAD if platform == "mobile" else {}
    schema["raw_features"] = sorted(RAW) if platform == "mobile" else []
    # Provider credentials (dashboard `tC`): stored through
    # sync_*_provider_credentials, mirrored keys stripped from the snapshot.
    schema["credentials"] = [
        {"provider": c["provider"], "field": c["field"], "path": f"{c['feature']}.{c['key']}",
         "aliases": [f"{c['feature']}.{a}" for a in c.get("aliases", [])],
         "editable": c.get("editable", True)}
        for c in d["tC"][platform]
    ]
    return schema, stats


for platform, var in [("tv", "ti"), ("mobile", "tw")]:
    schema, stats = convert(platform, var)
    json.dump(schema, open(f"{out_dir}/{platform}.json", "w", encoding="utf-8", newline="\n"), indent=2, ensure_ascii=False)
    print(platform, stats)

langs = [{"value": v, "label_en": l, "label_de": tr(l)} for v, l in d["tn"]]
tmdb_extra = [["en-AU", "English (Australia)"], ["en-CA", "English (Canada)"], ["en-GB", "English (United Kingdom)"]]
langs_tmdb = [x for x in langs if x["value"] != "none"] + [{"value": v, "label_en": l, "label_de": tr(l)} for v, l in tmdb_extra]
specials = [{"value": "device", "label_en": "Device default", "label_de": tr("Device default")},
            {"value": "original", "label_en": "Original audio", "label_de": tr("Original audio")}]
json.dump({"languages": langs, "languages_tmdb": langs_tmdb, "audio_specials": specials},
          open(f"{out_dir}/languages.json", "w", encoding="utf-8", newline="\n"), indent=2, ensure_ascii=False)
print("missing german:", len(missing))
if missing:
    json.dump(sorted(missing), open(f"{out_dir}/de_todo.json", "w", encoding="utf-8"), indent=1, ensure_ascii=False)
    sys.exit("translate the texts in de_todo.json (add them to de.json) and run again")
