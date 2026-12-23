"""Turn policy shared by the private Hermes agent and the Voice host. No I/O."""
import re
import unicodedata

MODES = ("auto", "fast", "deep", "plan")
_SIMPLE = frozenset("network_info window_status discover skills_list skill_view session_list calendar reminders set_timer attachment_status attachment_list extension_search read_file".split())
_READS = frozenset("clock battery cpu memory disk volume timer_left".split())
_TV = frozenset("mcp:lgtv:" + n for n in ("get_power_state", "get_system_info", "list_tvs", "get_volume"))

def request_mode(text, choice="auto"):
    q = re.sub(r"\s+", "", unicodedata.normalize("NFKC", text))
    if choice == "plan" or re.search(r"計画だけ|計画のみ|プランだけ|プランのみ|実行(?:は)?(?:せず|しない|不要|しなくて)|実行しないで|まず(?:は)?(?:計画|プラン)を?見せ", q):
        return "plan"
    if choice == "deep" or re.search(r"深く考え|よく考え|じっくり考え", q):
        return "deep"
    if re.search(r"計画を?(?:立て|作成|変更)|プランニング|原因.{0,12}(調|分析|究明|探)|修復して|比較して|分析して|インストールして|削除して|送信して|上書きして|整理して|改善して|調べて.{1,30}(計算|まとめ|比較|送|教)|てから.{1,40}(して|開|表示|起動|調べ)|その計画で|計画通り|作業を再開", q):
        return "work"
    return "fast"

def needs_plan(step, *, previous=0, batch=1, failed=False):
    if previous or batch != 1 or failed:
        return True
    if isinstance(step, str):
        return step not in _READS
    if not isinstance(step, dict) or not isinstance(step.get("args"), dict):
        return True
    name, args = step.get("name"), step["args"]
    if name == "application":
        return args.get("action") not in ("open", "launch")
    if name == "set_volume":
        return type(args.get("level")) is not int or not 0 <= args["level"] <= 70
    if name == "extension_call":
        return args.get("id") not in _TV
    return name not in _SIMPLE

def validate_plan(rows):
    if type(rows) is not list or not 2 <= len(rows) <= 6:
        raise ValueError("plan size")
    if any(type(x) is not str or not 3 <= len(x.strip()) <= 90 or
           not x.isprintable() or re.search(r"[<>{}|]|(?:https?://|password|token|secret|パスワード|認証鍵)", x, re.I)
           for x in rows):
        raise ValueError("invalid public step")
    clean = [x.strip() for x in rows]
    if len(set(clean)) != len(clean):
        raise ValueError("duplicate step")
    return clean
