"""Versioned owner preferences. No credentials, commands or arbitrary paths."""

import json
import math
import os
import re
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HOME = ROOT / "runtime/preferences"
PATH = HOME / "active.json"
STATE = ROOT / "runtime/hermes/state/experiment"
SCHEMA = {}


def group(section, items):
    for k, row in items.items():
        title, default, *bounds = row
        SCHEMA[k] = dict(section=section, title=title, default=default, bounds=bounds)


group(
    "memory",
    dict(
        history=("会話履歴を保存", True),
        historySearch=("過去の会話を検索", True),
        learn=("長期記憶を自動取得", True),
        fixed=("固定記憶を参照", True),
        automatic=("自動記憶を参照", True),
        cleanup=("自動整理", True),
        interval=("整理の間隔（日）", 7, 1, 365),
        age=("最低保持日数", 30, 1, 3650),
        idle=("未使用日数", 30, 1, 3650),
        window=("利用を集計する日数", 90, 1, 3650),
        uses=("削除対象の利用回数上限", 1, 0, 1000),
        results=("取得件数", 3, 1, 8),
        deadline=("検索期限（ミリ秒）", 300, 50, 2000),
    ),
)
group(
    "model",
    dict(
        model=("会話モデル", "gemma"),
        projector=("画像用プロジェクター", "builtin"),
        draft=("推論補助モデル", "builtin"),
        ctx=("コンテキスト長", 8192, [4096, 8192, 12288, 16384, 32768]),
        tokens=("最大生成トークン", 2048, 128, 8192),
        temp=("Temperature", 0.25, 0, 2, 0.05),
        topK=("Top-K", 64, 1, 256),
        topP=("Top-P", 0.95, 0.05, 1, 0.01),
        minP=("Min-P", 0.0, 0, 1, 0.01),
        thinking=("思考モード", False),
        mtp=("MTP 推論高速化", True),
        gpu=("GPU 配置", "全層", ["全層", "自動", "層数指定"]),
        layers=("GPU 層数", 99, 0, 200),
        cache=("KV キャッシュ", "q8_0", ["q8_0", "f16", "q4_0"]),
        flash=("Flash Attention", "on", ["auto", "on", "off"]),
        batch=("バッチサイズ", 2048, [128, 256, 512, 1024, 2048, 4096]),
    ),
)
group(
    "input",
    dict(
        whisper=("Whisper モデル", "turbo"),
        detect=("待ち受け判定値（低いほど敏感）", 0.36, 0.15, 0.85, 0.01),
        onset=("最短発話（ミリ秒）", 200, 96, 800),
        silence=("発話後の無音（ミリ秒）", 650, 500, 2000),
        prefix=("先頭の保持（ミリ秒）", 300, 100, 1200),
        noise=("雑音抑制", True),
        strength=("抑制強度", 1.25, 0.1, 2.5, 0.05),
        echo=("エコー除去", True),
        barge=("読み上げ中の割り込み", True),
        rms=("割り込みの音量しきい値", 170, 60, 1500),
        span=("割り込みの最低持続時間（ミリ秒）", 512, 240, 1500),
        speakerGate=("登録した話者を照合", True),
        quality=("誤認識を抑制", True),
    ),
)
group(
    "voice",
    dict(
        speaker=("VOICEVOX 音声", 3, 0, 2147483647),
        speech=("読み上げる", True),
        lookahead=("文節を先読み", True),
        speedScale=("話速", 1.02, 0.5, 2, 0.01),
        pitchScale=("音高", 0.0, -0.15, 0.15, 0.01),
        intonationScale=("抑揚", 0.93, 0, 2, 0.01),
        volumeScale=("音量", 1.0, 0.05, 1.5, 0.01),
        prePhonemeLength=("開始前の無音（秒）", 0.06, 0, 0.5, 0.01),
        postPhonemeLength=("終了後の無音（秒）", 0.1, 0, 0.5, 0.01),
        readings=("読み方（1行に 表記=よみ）", ""),
    ),
)
group(
    "agent",
    dict(
        tools=("自律的にツールを選択", True),
        chain=("複数のツールを連続実行", True),
        learnSkills=("手順を自動学習", True),
        skills=("スキルを再利用", True),
        turns=("推論ステップ上限", 12, 1, 20),
        calls=("ツール呼び出し上限", 10, 1, 10),
        timeout=("処理期限（秒）", 80, 15, 180),
        tone=(
            "話し方",
            "落ち着いた執事",
            ["落ち着いた執事", "親しみやすい", "丁寧な敬語", "簡潔で事務的"],
        ),
        detail=("回答の長さ", "簡潔", ["短く", "簡潔", "詳しく"]),
        persona=("追加の口調・応答方針", ""),
    ),
)
group(
    "screen",
    dict(
        vision=("画像理解", True),
        capture=("画面取得", True),
        ocr=("画面の文字を読み取る", True),
        pointer=("リモートパッド・キー入力", True),
        macTasks=("手動パネルの自動操縦", True),
    ),
)
PERMISSIONS = dict(
    application="アプリの起動・終了",
    window_status="ウインドウ情報",
    screen_read="画面の内容",
    terminal="ターミナル",
    read_file="ファイル読み取り",
    write_file="ファイル書き込み",
    search_files="ファイル検索",
    calendar="カレンダー",
    reminders="リマインダー参照",
    reminder_add="リマインダー追加",
    note_append="メモ追記",
    web_search="Web 検索",
    network_info="ネットワーク情報",
    skills_list="スキル一覧",
    skill_view="スキル参照",
    skill_manage="スキル編集",
    memory="記憶ツール",
    session_list="会話一覧",
    discover="機能探索",
    set_timer="タイマー",
    set_volume="音量",
)
HIGH = {"write_file", "skill_manage", "web_search", "note_append", "reminder_add"}
for scope in ("local", "remote"):
    group(
        scope,
        {
            scope + "_" + k: (
                label,
                "確認" if k in HIGH else "許可",
                ["無効", "確認"] + ([] if k in HIGH else ["許可"]),
            )
            for k, label in PERMISSIONS.items()
        },
    )
DEFAULT = {k: r["default"] for k, r in SCHEMA.items()}
MODEL = {k for k, r in SCHEMA.items() if r["section"] == "model"}
AGENT = {k for k, r in SCHEMA.items() if r["section"] == "agent"}
ENGINE = MODEL - {"temp", "topK", "topP", "minP", "tokens"}
VOICE = {
    "speaker",
    "speedScale",
    "intonationScale",
    "pitchScale",
    "volumeScale",
    "prePhonemeLength",
    "postPhonemeLength",
}


def validate(data):
    if type(data) != dict or data.keys() != DEFAULT.keys():
        raise ValueError("設定項目が一致しません")
    for key, v in data.items():
        info = SCHEMA[key]
        base, b = info["default"], info["bounds"]
        if type(base) == float:
            valid = type(v) in (int, float) and math.isfinite(v)
        else:
            valid = type(v) == type(base)
        if valid and b:
            valid = v in b[0] if len(b) == 1 else b[0] <= v <= b[1]
        if not valid:
            raise ValueError(info["title"] + " の値が不正です")
    for key in ("model", "whisper", "draft", "projector"):
        if not re.fullmatch("[a-zA-Z0-9_-]{1,80}", data[key]):
            raise ValueError("モデル識別子を確認してください")
    if data["ctx"] - data["tokens"] < 3072:
        raise ValueError("会話・ツール用に3072トークン以上残してください")
    if len(data["persona"]) > 240 or any(not c.isprintable() and c != "　" for c in data["persona"]):
        raise ValueError("応答方針は240文字までです")
    if len(data["readings"]) > 2400 or any(
        line and not re.fullmatch(r"[^=\r\n]{1,40}=[あ-んァ-ヶーぁ-ゖ]{1,60}", line)
        for line in data["readings"].splitlines()
    ):
        raise ValueError("読みはかなで指定します。例 AI=エーアイ")
    if data["mtp"] and data["draft"] == "none":
        raise ValueError("MTPには推論補助モデルが必要です")
    if data["vision"] and data["projector"] == "none":
        raise ValueError("画像理解にはプロジェクターが必要です")
    if data["cache"] == "q4_0" and data["flash"] == "off":
        raise ValueError("量子化キャッシュにはFlash Attentionを使用してください")
    return data


def atomic(path, obj):
    path.parent.mkdir(exist_ok=True, parents=True, mode=0o700)
    if path.parent.resolve() != path.parent.absolute() or path.is_symlink():
        raise ValueError("保存先が不正です")
    raw = obj if isinstance(obj, str) else json.dumps(obj, ensure_ascii=False, allow_nan=False)
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as f:
        f.write(raw)
        f.flush()
        os.fsync(f.fileno())
    os.replace(f.name, path)


def current():
    if not PATH.exists():
        config = ROOT / "config/voicevox.json"
        voice = json.loads(config.read_text()) if config.exists() else {}
        return dict(version=1, rev=0, values=validate({**DEFAULT, **voice}), profiles={})
    if PATH.is_symlink() or PATH.resolve() != PATH:
        raise ValueError("設定パスを確認してください")
    record = json.loads(PATH.read_text())
    if record["version"] != 1:
        raise ValueError("非対応の設定です")
    validate(record["values"])
    return record


def get():
    return current()["values"]


def commit(values, rev):
    old = current()
    if rev != old["rev"]:
        raise ValueError("別の画面で変更されました。開き直してください")
    validate(values)
    profiles = dict(old["profiles"])
    for d in (old["values"], values):
        profiles[d["model"]] = {k: d[k] for k in MODEL}
    atomic(HOME / "versions" / f"{rev:09d}.json", old)
    atomic(PATH, dict(version=1, rev=rev + 1, values=values, profiles=profiles))
    for path in sorted((HOME / "versions").glob("*.json"))[:-20]:
        path.unlink()


def staged():
    raw = os.environ.pop("BROWNIE_STAGE", None)
    return validate(json.loads(raw)) if raw else get()


def options(d):
    return {
        k: d[k] for k in AGENT | {"ctx", "tokens", "topK", "topP", "temp", "minP", "thinking", "vision"}
    }


def permissions(p, scope):
    return {k: p[scope + "_" + k] for k in PERMISSIONS}
