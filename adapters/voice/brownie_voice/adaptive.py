"""Deterministic per-request sampling and request grouping. No host I/O."""
import re

# label, temperature, nucleus, candidates, minimum, tokens, repetition, thinking, seconds
PROFILES = {
    "social": ("日常会話", .55, .95, 64, .03, 512, 1.08, False, 45),
    "general": ("一般質問", .35, .90, 48, .03, 1536, 1.06, False, 80),
    "fact": ("事実確認", .10, .85, 32, .05, 1024, 1.03, False, 80),
    "tool": ("ツール選択", .10, .80, 24, .05, 2048, 1.0, False, 120),
    "plan": ("計画立案", .50, .95, 64, .02, 2048, 1.05, True, 180),
    "analysis": ("論理的推論", .35, .90, 48, .02, 2048, 1.05, True, 180),
    "code": ("プログラミング", .25, .90, 48, .03, 2048, 1.02, True, 180),
    "retry": ("エラー分析・再計画", .45, .95, 64, .02, 2048, 1.04, True, 180),
    "creative": ("アイデア・創作", .85, .98, 96, .01, 2048, 1.12, False, 120),
    "media": ("資料・画像解析", .15, .85, 32, .05, 2048, 1.03, False, 120),
    "memory": ("記憶の整理", .10, .80, 24, .05, 512, 1.0, False, 60),
    "verify": ("実行結果の検証", 0., 1., 1, 0., 256, 1.0, False, 30),
    "final": ("最終回答", .40, .92, 48, .03, 2048, 1.05, False, 120),
}
FIELDS = ("temp", "topP", "topK", "minP", "tokens", "repeat", "thinking", "seconds")


def classify(text, *, materials=False, planned=False, retry=False, completed=False):
    if retry:
        return "retry"
    if completed:
        return "final"
    if planned:
        return "tool"
    if materials:
        return "media"
    for key, pattern in (
        ("tool", "操作して|開いて|起動|実行して|設定して|変更して|検索して|終了して|登録して|インストール|タイマー|削除して|送信して"),
        ("memory", "覚えて|記憶して|忘れて|思い出して"),
        ("code", r"コード|プログラム|実装|Python|JavaScript|SQL"),
        ("analysis", "比較|分析|検証|推論|計算|判断して|原因|深く考え"),
        ("creative", "物語|創作|アイデア|キャッチコピー|俳句|作詞|考案|提案して"),
        ("fact", "電池|充電|バッテリ|何時|現在地|残量|天気|調べ|時刻|接続端末"),
        ("social", r"^(こんにちは|こんばんは|おはよう|ありがとう|もしもし|聞こえ|お疲れ)"),
    ):
        if re.search(pattern, text, re.I):
            return key
    return "general"


def sample_profile(prefs, key):
    label, *defaults = PROFILES[key]
    auto = prefs.get("adaptive", True)
    values = dict(zip(FIELDS, defaults))
    if auto:
        for field in values:
            values[field] = prefs.get("tune_" + key + "_" + field, values[field])
    else:
        values.update(temp=.25, topP=.95, topK=64, minP=0., repeat=1., thinking=False)
        for field in values:
            values[field] = prefs.get(field, values[field])
        label = "固定設定"
    values["tokens"] = min(values["tokens"], prefs.get("tokens", 2048))
    values["seconds"] = min(values["seconds"], prefs.get("workTimeout", 180))
    if key == "verify":
        values.update(temp=0., topK=1, topP=1., minP=0., thinking=False)
        label = PROFILES[key][0]
    return dict(key=key, label=label, **values)


def request_groups(rows):
    """Retain leaf identifiers for approval, cancellation and archive operations."""
    buckets, files = {}, {}
    for item in rows:
        if item.get("archive"):
            files[item["id"]] = item
        else:
            buckets.setdefault(item.get("requestId", item["id"]), []).append(item)
    result = []
    for key, turns in buckets.items():
        turns.sort(key=lambda x: x["created"])
        related = []
        for turn in reversed(turns):
            for fid in turn.get("files", []):
                if fid in files:
                    related.append(files.pop(fid))
        parts = turns + related
        top = next((p for state in ("approval", "running", "paused", "queued")
                    for p in reversed(parts) if p["state"] == state), turns[-1])
        group = dict(top, id=key, target=top["id"], members=parts,
                     created=turns[0]["created"], updated=max(p["updated"] for p in parts),
                     tools=sum(p.get("tools", 0) for p in turns),
                     retries=sum(p.get("retries", 0) for p in turns))
        group["purpose"] = next((p["purpose"] for p in turns if p.get("purpose")), "")
        result.append(group)
    return sorted(result + list(files.values()), key=lambda x: -x["updated"])
