"""thala 功能架構文件自動化測試：不執行 docker、thala、thala-ctl 或 cargo。"""
from __future__ import annotations

import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import pytest

ROOT = Path(__file__).resolve().parents[1]
ARCH = ROOT / "docs/architecture"


def _load_tool(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


REVIEW = _load_tool("thala_architecture_review", "tools/architecture_review.py")
OVERLAY = REVIEW.OVERLAY
FEATURE = _load_tool("thala_architecture_feature_check", "tools/architecture_feature_check.py")


def documents():
    return REVIEW.load(ARCH / "facts.json"), REVIEW.load(ARCH / "architecture.json")


SOURCE_REVISION = "3cecd61659189a5bd18ef135e90221a56f1c098b"
ARCHIFY_REVISION = "9045d28304f325409b5170198633bb653fc203b9"  # tt-a1i/archify v3.3.5
EXPECTED_FEATURES = [
    "01-work-intake",
    "02-planning-next-step",
    "03-agent-dispatch",
    "04-job-isolation",
    "05-review-gates",
    "06-merge-ship",
    "07-owner-intervention",
    "08-m5-trial",
    "09-container-ops",
    "10-state-audit",
    "11-external-integration",
    "12-direct-multi-repo",
]


def test_pinned_facts_match_projection():
    result = REVIEW.verify(ROOT)
    assert result["ok"] and result["source_revision"] == SOURCE_REVISION
    toolchain = REVIEW.load(ARCH / "toolchain.json")
    assert toolchain["schema_version"] == 2
    assert (toolchain["archify_revision"], toolchain["archify_version"]) == (ARCHIFY_REVISION, "3.3.5")
    overview = toolchain["pages"]["overview"]
    assert overview["source_revision"] == SOURCE_REVISION and overview["diagram_type"] == "architecture"
    assert set(overview["sha256"]) == {"facts", "ir", "delivery", "html"}
    summary = REVIEW.verify_pages(ROOT)
    assert "overview" in summary and set(summary) == set(toolchain["pages"])
    assert set(toolchain["pages"]) == {"overview"} | set(EXPECTED_FEATURES)
    facts, ir = documents()
    meta = ir["meta"]
    assert meta["locale"] == "zh-TW" and meta["output"] == "docs/architecture/architecture.html"
    assert meta["quality_profile"] == "showcase" and "renderer" not in meta and "viewBox" not in meta


@pytest.mark.parametrize(
    "defect",
    [
        "hash",
        "node",
        "relation",
        "direction",
        "revision",
        "duplicate",
        "self-evidence",
        "boundary",
        "boundary-member",
        "double-membership",
    ],
)
def test_corrupted_architecture_is_rejected(defect):
    facts, ir = documents()
    facts, ir = copy.deepcopy(facts), copy.deepcopy(ir)
    if defect == "hash":
        facts["components"][0]["evidence"][0]["excerpt_sha256"] = "0" * 64
    elif defect == "node":
        ir["components"].pop()
    elif defect == "relation":
        ir["connections"].pop()
    elif defect == "direction":
        ir["connections"][0]["from"], ir["connections"][0]["to"] = (
            ir["connections"][0]["to"],
            ir["connections"][0]["from"],
        )
    elif defect == "revision":
        ir["meta"]["repository"]["revision"] = "0" * 40
    elif defect == "duplicate":
        ir["components"].append(copy.deepcopy(ir["components"][0]))
    elif defect == "self-evidence":
        facts["components"][0]["evidence"][0]["path"] = "docs/architecture/facts.json"
    elif defect == "boundary":
        ir["boundaries"].pop()
    elif defect == "boundary-member":
        ir["boundaries"][0]["wraps"] = ir["boundaries"][0]["wraps"][1:]
    elif defect == "double-membership":
        facts["boundaries"][0]["wraps"].append(facts["boundaries"][1]["wraps"][0])
        ir["boundaries"][0]["wraps"] = list(facts["boundaries"][0]["wraps"])
    with pytest.raises(ValueError):
        REVIEW.verify(ROOT, facts, ir)


def test_thala_feature_overview_follows_domain_and_boundary_contracts():
    facts, ir = documents()
    nodes = {n["id"]: n for n in facts["components"]}
    # 嚴格遵守計畫 §21A P1 名詞政策：不得發明 WorkSpec、PolicyGrant、ArtifactRevision 等禁止別名
    forbidden_terms = ("WorkSpec", "PolicyGrant", "ArtifactRevision", "WorkflowRun", "AgentInstance")
    full_text = json.dumps(facts, ensure_ascii=False)
    for term in forbidden_terms:
        assert term not in full_text, term
    # 11 個功能群皆在總覽節點中且每個節點皆有「功能名稱＋一句話作用說明（sublabel）」
    expected_nodes = {
        "work-intake",
        "owner-intervention",
        "jev-shadow-proxy",
        "github-forge",
        "container-ops",
        "ops-audit",
        "planning-next-step",
        "decision-judgment",
        "child-split",
        "persona-skill",
        "agent-dispatch",
        "state-audit",
        "monitor-doctor",
        "merge-ship",
        "harvest",
        "managed-repo",
        "daemon-supervisor",
        "m5-envelope",
        "job-isolation",
        "wrapper-sandbox",
        "external-agents",
        "review-gates",
    }
    assert set(nodes) == expected_nodes
    for cid, node in nodes.items():
        assert node.get("sublabel") and len(node["sublabel"]) >= 8, cid
    # 四個互斥的權限與環境邊界，涵蓋全部 22 個總覽節點，並明確鎖定關鍵權限歸屬
    bounds = {b["id"]: b for b in facts["boundaries"]}
    assert set(bounds) == {"host-external", "daemon-root-zone", "job-sandbox", "core-state-zone"}
    assert "monitor-doctor" in bounds["daemon-root-zone"]["wraps"]
    assert "monitor-doctor" not in bounds["core-state-zone"]["wraps"]
    assert {"planning-next-step", "state-audit", "decision-judgment", "m5-envelope"}.issubset(
        bounds["core-state-zone"]["wraps"]
    )
    assert "m5-envelope" not in bounds["daemon-root-zone"]["wraps"]
    assert {"wrapper-sandbox", "external-agents", "review-gates"} == set(bounds["job-sandbox"]["wraps"])
    wrapped = [w for b in facts["boundaries"] for w in b["wraps"]]
    assert len(wrapped) == len(set(wrapped)) and set(wrapped) == set(nodes)
    assert [b["label"] for b in ir["boundaries"]] == [b["label"] for b in facts["boundaries"]]


def _pages_and_toolchain():
    return REVIEW.load(ARCH / "pages.json"), REVIEW.load(ARCH / "toolchain.json")


def test_overlay_tool_is_the_pinned_skill_copy():
    _, toolchain = _pages_and_toolchain()
    overlay = toolchain["overlay"]
    assert overlay["tool"] == "tools/architecture_overlay.py"
    assert overlay["skill_path"] == "architecture-fact-layer/scripts/viewer_overlay.py"
    assert overlay["skill_revision"] == toolchain["skill_revision"]
    assert hashlib.sha256((ROOT / overlay["tool"]).read_bytes()).hexdigest() == overlay["sha256"]
    assert overlay["version"] == OVERLAY.VERSION


def test_pages_json_matches_feature_readme():
    pages, _ = _pages_and_toolchain()
    readme = (ARCH / "features/README.md").read_text(encoding="utf-8")
    REVIEW.check_pages_readme(pages, readme)
    assert [f["order"] for f in pages["features"]] == list(range(1, 13))
    assert [f["id"] for f in pages["features"]] == EXPECTED_FEATURES
    entries = REVIEW.page_entries(pages)
    assert entries[0]["id"] == "overview" and sum(1 for e in entries if "parent" not in e) == 13
    broken = copy.deepcopy(pages)
    broken["features"][4]["title"] = "錯誤標題"
    with pytest.raises(ValueError):
        REVIEW.check_pages_readme(broken, readme)
    with pytest.raises(ValueError):
        REVIEW.check_pages_readme(pages, readme.replace("| 05 | `05-review-gates`", "| 05 | `05-gates`"))


def test_every_page_carries_current_overlay():
    pages, toolchain = _pages_and_toolchain()
    available = set(toolchain["pages"])
    for page_id, entry in toolchain["pages"].items():
        html = (ARCH / entry["html"]).read_bytes()
        original = OVERLAY.remove(html)
        assert hashlib.sha256(original).hexdigest() == entry["sha256"]["delivery"]
        assert OVERLAY.apply(original, REVIEW.overlay_manifest(pages, available), page_id) == html
        nav = html.decode("utf-8").split('<nav id="sw-overlay-nav"', 1)[1].split("</nav>", 1)[0]
        assert nav.count('aria-current="page"') == 1
        assert nav.count("<a ") == len(available) - 1
        assert nav.count('aria-disabled="true"') == len(REVIEW.page_entries(pages)) - len(available)


def _tamper(kind: str):
    pages, toolchain = _pages_and_toolchain()
    toolchain = copy.deepcopy(toolchain)
    entry = toolchain["pages"]["overview"]
    html = (ARCH / entry["html"]).read_bytes()
    if kind == "overlay-block":
        changed = html.replace("滾輪縮放".encode(), "拖曳縮放".encode(), 1)
    elif kind == "svg":
        changed = html.replace(b'data-node-id="state-audit"', b'data-node-id="state-audit2"', 1)
    elif kind == "outside-block":
        changed = html.replace(b"<title>", b"<title>edited ", 1)
    elif kind == "dead-link":
        fake_pages = copy.deepcopy(pages)
        ghost = f"{fake_pages['features'][0]['id']}-2"
        fake_pages["features"][0]["continuations"] = [ghost]
        changed = OVERLAY.apply(
            OVERLAY.remove(html),
            REVIEW.overlay_manifest(fake_pages, set(toolchain["pages"]) | {ghost}),
            "overview",
        )
        assert f"{ghost}.html".encode() in changed and not (ARCH / "features" / f"{ghost}.html").exists()
    else:
        raise AssertionError(kind)
    assert changed != html
    entry["sha256"]["html"] = hashlib.sha256(changed).hexdigest()
    read = lambda rel: changed if rel == entry["html"] else (ARCH / rel).read_bytes()
    return toolchain, pages, read


@pytest.mark.parametrize("kind", ["overlay-block", "svg", "outside-block", "dead-link"])
def test_overlay_tampering_is_rejected(kind):
    toolchain, pages, read = _tamper(kind)
    with pytest.raises(ValueError):
        REVIEW.verify_pages(ROOT, toolchain, pages, read=read)


def test_unintegrated_or_drifted_pages_are_rejected():
    pages, toolchain = _pages_and_toolchain()
    stale = copy.deepcopy(toolchain)
    stale["overlay"]["sha256"] = "0" * 64
    with pytest.raises(ValueError):
        REVIEW.verify_pages(ROOT, stale, pages)
    ghost = copy.deepcopy(toolchain)
    ghost["pages"]["99-ghost"] = copy.deepcopy(ghost["pages"]["overview"])
    with pytest.raises(ValueError):
        REVIEW.verify_pages(ROOT, ghost, pages)
    bad_pages = copy.deepcopy(pages)
    bad_pages["features"][0]["continuations"] = ["01-work-intake-3"]
    with pytest.raises(ValueError):
        REVIEW.load_pages(ROOT, bad_pages)


def _feature_fixture(tmp_path, page_id="05-review-gates", **mutate):
    facts, _ = documents()
    anchor = copy.deepcopy(facts["components"][0]["evidence"][0])
    parts = [
        {
            "id": f"p{i}",
            "label": f"參與者 {i}",
            "type": "backend",
            "overview_component": None,
            "responsibility": "測試",
            "basis": "observed",
            "evidence": [anchor],
        }
        for i in range(3)
    ]
    steps = [
        {
            "id": f"s{i}",
            "from": f"p{i % 3}",
            "to": f"p{(i + 1) % 3}",
            "label": f"步驟 {i}",
            "phase": "甲" if i < 2 else "乙",
            "basis": "observed",
            "evidence": [anchor],
        }
        for i in range(4)
    ]
    doc = {
        "schema_version": 1,
        "document_type": "feature-facts",
        "feature": {"id": page_id, "order": int(page_id[:2]), "title": "測試"},
        "repository": copy.deepcopy(facts["repository"]),
        "diagram_type": "sequence",
        "scope": {"includes": ["x"], "excludes": []},
        "participants": parts,
        "steps": steps,
        "unknowns": [],
        "conflicts": [],
    }
    ir = {
        "schema_version": 1,
        "diagram_type": "sequence",
        "meta": {
            "title": "thala｜測試",
            "locale": "zh-TW",
            "output": f"docs/architecture/features/{page_id}.html",
            "quality_profile": "showcase",
            "repository": {**facts["repository"], "provider": "github"},
        },
        "participants": [{"id": p["id"], "label": p["label"]} for p in parts],
        "messages": [
            {"id": s["id"], "from": s["from"], "to": s["to"], "label": s["label"], "y": 170 + 40 * i}
            for i, s in enumerate(steps)
        ],
        "segments": [{"from": 150, "to": 250, "label": "甲"}, {"from": 260, "to": 330, "label": "乙"}],
    }
    for _, fn in mutate.items():
        fn(doc, ir)
    (tmp_path / f"{page_id}.facts.json").write_text(json.dumps(doc, ensure_ascii=False), encoding="utf-8")
    (tmp_path / f"{page_id}.json").write_text(json.dumps(ir, ensure_ascii=False), encoding="utf-8")
    return tmp_path / f"{page_id}.facts.json"


def test_feature_fixture_passes(tmp_path):
    probs = FEATURE.check(_feature_fixture(tmp_path))
    assert list(probs) == [] and probs.warnings == []


def _too_many_participants(doc, ir):
    anchor = doc["participants"][0]["evidence"][0]
    for i in range(3, 9):
        doc["participants"].append(
            {**doc["participants"][0], "id": f"p{i}", "label": f"參與者 {i}", "evidence": [anchor]}
        )
        ir["participants"].append({"id": f"p{i}", "label": f"參與者 {i}"})


@pytest.mark.parametrize(
    "rule, mutate",
    [
        ("participants", _too_many_participants),
        (
            "steps",
            lambda d, i: [
                d["steps"].append({**d["steps"][1], "id": f"x{n}", "phase": "乙"})
                or i["messages"].append({**i["messages"][1], "id": f"x{n}", "y": 400 + 40 * n})
                for n in range(27)
            ],
        ),
        ("single-message-phase", lambda d, i: d["steps"][3].update(phase="丙")),
        ("variant", lambda d, i: d["steps"][0].update(variant="emphasis")),
        ("ir-variant", lambda d, i: i["messages"][0].update(variant="dashed")),
        (
            "self-arrow",
            lambda d, i: (
                d["steps"][0].update(to=d["steps"][0]["from"]),
                i["messages"][0].update(to=d["steps"][0]["from"]),
            ),
        ),
        ("viewbox", lambda d, i: i["meta"].update(viewBox=[1200, 800])),
        ("unknown-page", None),
    ],
)
def test_feature_check_rules_are_enforced(tmp_path, rule, mutate):
    path = (
        _feature_fixture(tmp_path, page_id="05-review-gates-9")
        if rule == "unknown-page"
        else _feature_fixture(tmp_path, m=mutate)
    )
    assert FEATURE.check(path), rule


def test_feature_check_warnings_do_not_block(tmp_path):
    long_label = "非常長的參與者名稱超過十五單位"
    path = _feature_fixture(
        tmp_path,
        m=lambda d, i: (
            d["steps"][0].update(note="送出｜等待"),
            d["participants"][0].update(label=long_label),
            i["participants"][0].update(label=long_label),
        ),
    )
    probs = FEATURE.check(path)
    assert list(probs) == [] and len(probs.warnings) == 2
    ok = FEATURE.check(_feature_fixture(tmp_path, m=lambda d, i: d["steps"][0].update(note="Linux｜Windows：容器｜本機")))
    assert ok.warnings == []


def test_no_personal_paths_in_architecture_artifacts():
    target_files = (
        list(ARCH.rglob("*.md"))
        + list(ARCH.rglob("*.json"))
        + list(ARCH.rglob("*.html"))
        + list((ROOT / "tools").glob("architecture_*.py"))
        + [Path(__file__).resolve()]
    )
    home_prefix = "/" + "home" + "/"
    for path in target_files:
        text = path.read_text(encoding="utf-8")
        assert home_prefix not in text, f"R-21 violation in {path.relative_to(ROOT)}"
