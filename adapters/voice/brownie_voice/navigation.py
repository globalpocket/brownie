"""Ephemeral voice context. No I/O, model-supplied URLs or arbitrary UI targets."""

import re
import unicodedata
from collections import deque
from dataclasses import dataclass
from urllib.parse import urlsplit

SITES = {
    "apple": ("アップル", "www.apple.com/jp/", ("apple", "アップル", "あっぷる")),
    "google": ("グーグル", "www.google.com/", ("google", "グーグル")),
    "youtube": ("ユーチューブ", "www.youtube.com/", ("youtube", "ユーチューブ")),
    "github": ("ギットハブ", "github.com/", ("github", "ギットハブ", "ギットハヴ")),
    "microsoft": (
        "マイクロソフト",
        "www.microsoft.com/ja-jp/",
        ("microsoft", "マイクロソフト"),
    ),
    "amazon": ("アマゾン", "www.amazon.co.jp/", ("amazon", "アマゾン")),
    "yahoo": ("ヤフー", "www.yahoo.co.jp/", ("yahoo", "ヤフー")),
    "openai": (
        "オープンエーアイ",
        "openai.com/ja-JP/",
        ("openai", "オープンai", "オープンエーアイ"),
    ),
}
PRODUCTS = {
    "iphone": ("iphone", "アイフォン", "アイフォーン", "アイホン"),
    "ipad": ("ipad", "アイパッド"),
    "mac": ("mac", "マック"),
    "watch": ("applewatch", "アップルウォッチ"),
    "airpods": ("airpods", "エアポッズ"),
}
BROWSER = (
    r"(?:ブラウザ[ー]?|サファリ|safari|インターネットを見るアプリ|ウェブブラウザ[ー]?)"
)
DISPLAY = r"(?:表示|開い|ひらい|見せ|見たい|アクセス|移動|行っ|出し|出せ|見に|連れて|つない|映し|お願い|切り替え|見られ|開け)"
PAGE = r"(?:公式|ホームページ|ページ|サイト|ウェブ|webサイト)"
NEGATIVE = re.compile(
    r"(?:て|で)(?:は|わ|も)?(?:いけな|いけません|だめ|ダメ|駄目|ほしくな|欲しくな|ほしくありま|欲しくありま)"
    r"|禁止|(?:開|ひら)か(?:ず|ない|なく|ぬ)|表示し(?:なく|ません)|(?:開く|表示する|アクセスする)必要(?:は|が)?(?:ない|ありませ)"
)
BLOCK = re.compile(
    r'ないで|ほしくない|欲しくない|開かない|いらない|する必要|なくて|するな|やめ|不要|せず|しない|なくても|禁止|取消|やめ|しなく|無視|方法|仕方|もしも|仮に|だったら|たらどう|と言|って言|と書|「|」|[“”"<>;/{}]|送信|削除|消去|支払|購入|注文|ログイン|入力|インストール|ダウンロード|保存|投稿|パスワード|認証|実行|貼り付け|強制|シャットダウン|再起動|コマンド|シェル|メール|変更|アドレス|検索して送'
)
REFERENCE = re.compile(
    r"それ|これ|その|この|さっき|先ほど|先程|前の|今の|手前|今開|そこ|ここ|こっち|あれ"
)
END = r"(?:くださいませ|ください|下さい|もらえる|もらえますか|いただけますか|くれる|くれますか|欲しい|ほしい|お願い(?:します)?)?"


def clean(text):
    if (
        not isinstance(text, str)
        or not 0 < len(text) <= 200
        or any(unicodedata.category(c).startswith("C") for c in text)
    ):
        return ""
    return (
        unicodedata.normalize("NFKC", text).lower().replace(" ", "").strip("。、,.!?")
    )


def domain(url):
    try:
        p = urlsplit(url)
        host = p.hostname
        if (
            p.scheme != "https"
            or not host
            or p.netloc != host
            or len(host) > 100
            or not re.fullmatch(
                r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,24}", host
            )
            or "xn--" in host
            or host.split(".")[-1]
            in (
                "local",
                "localhost",
                "internal",
                "home",
                "test",
                "invalid",
                "example",
                "onion",
                "arpa",
                "lan",
            )
        ):
            return None
        return host
    except ValueError:
        return None


@dataclass(frozen=True)
class Plan:
    kind: str
    key: str = ""


def site_plan(text, current=None):
    q = clean(text)
    if (
        not q
        or NEGATIVE.search(q)
        or BLOCK.search(q)
        or re.search(
            r"終了|閉じ|消し|とは|について|って何|どうや|[&$]|開いたら|してから.*(?:して|せて)",
            q,
        )
    ):
        return None
    if re.search(
        r"やめ|出さない|見ない|行かない|表示は不要|開くな|表示するな|見せるな|見せず|ほかの|以外|[.]",
        q,
    ):
        return None
    if not re.search(DISPLAY, q) or re.search(
        r"[^ ]\.(?:com|jp|net|org|io|co|evil)|[\\:]|見せた|開いた|開いてる|開いている|表示され|出した|表示した|見せなく",
        q,
    ):
        return None
    browser = re.search(BROWSER, q)
    names = [
        k
        for k, (_, _, aliases) in SITES.items()
        if any(
            re.search(r"(?<![a-z0-9])" + re.escape(a) + r"(?![a-z0-9])", q)
            if a.isascii()
            else a in q
            for a in aliases
        )
    ]
    products = [k for k, aliases in PRODUCTS.items() if any(a in q for a in aliases)]
    if len(names) > 1 or len(products) > 1:
        return Plan("clarify")
    if products == ["watch"] and current == "apple" and not browser:
        names = []
    if (
        products
        and (names == ["apple"] or (not names and current == "apple"))
        and (re.search(PAGE, q) or re.search(r"見せ|見たい|移動|表示", q))
    ):
        return Plan("product" if names and current != "apple" else "link", products[0])
    if names:
        if re.search(
            r"検索|動画|再生|ショッピング|ニュース|アカウント|ヘルプ|サポート|地図|商品",
            q,
        ):
            return None
        if names == ["youtube"] and not browser and not re.search(PAGE, q):
            return None
        if (
            browser
            or re.search(PAGE, q)
            or re.search(r"開い|見せ|表示|アクセス|ひらい|見たい|連れて", q)
        ):
            if not any(
                a + "株式会社" in q or a + "銀行" in q or a + "社以外" in q
                for a in SITES[names[0]][2]
            ):
                return Plan("site", names[0])
    if re.search(PAGE, q) and not REFERENCE.search(q) and not products:
        subject = re.sub(
            "^(?:ねえ|じゃあ|では|ブラウニー|、|,)*"
            + BROWSER
            + "(?:を開いて|で|から|を使って)?[、,]?",
            "",
            q,
        )
        m = re.fullmatch(
            r"([a-zぁ-んァ-ヶー一-龠々]{2,30}?)(?:の)?(?:公式)?(?:ウェブサイト|webサイト|ホームページ|サイト|ページ)(?:を|に|へ)?"
            + DISPLAY
            + r".{0,14}",
            subject,
        )
        if (
            m
            and not re.search(
                r"^(?:製品|公式|会社|ウェブ|ホーム|別の|一つ|右|左|同じ|最初|最後|元の|新しい|さきほどの)$",
                m[1],
            )
            and not re.search(
                r"自分|私|僕|うち|会社の|個人|前|次|今|画面|開い|見せ|した|する|して|どこ|パス|タブ|戻|上|下|名前|連絡|番号",
                m[1],
            )
        ):
            return Plan("ask", m[1])
    return None


class Context:
    def __init__(self):
        self.history = deque(maxlen=8)
        self.pending = None

    def remember(self, n, app, op, ok, site=None):
        self.history.append((n, app, op, bool(ok), site))

    def recent(self, n):
        return [item for item in self.history if 0 < n - item[0] <= 8]

    def prior_app(self, n, front):
        """Ignore failed effects, the current app, and apps subsequently quit."""
        excluded = {front}
        for _, app, op, ok, _ in reversed(self.recent(n)):
            if ok and op == "quit_app":
                excluded.add(app)
            if ok and app not in excluded:
                return app
        return None

    def target(self, n):
        rows = self.recent(n)
        if not rows or not rows[-1][3] or rows[-1][2] == "quit_app":
            return None
        return rows[-1][1]

    def site(self, n):
        for _, app, op, ok, key in reversed(self.recent(n)):
            if (
                not ok
                or app != "safari"
                or op in ("close_window", "quit_app", "next_tab", "prev_tab", "launch")
            ):
                break
            if key:
                return key
        return None

    def confirm(self, n, q, now):
        item, self.pending = self.pending, None
        if not item or item[0] + 1 != n or now > item[1]:
            return None
        _, _, kind, data = item
        q = clean(q)
        if q in ("いいえ", "やめて", "キャンセル", "中止", "やめます", "やめる"):
            return Plan("cancel")
        if kind == "ask" and re.fullmatch(
            r"(?:はい|お願い(?:します)?|検索して(?:ください)?|はい[、,]?検索して(?:ください)?)",
            q,
        ):
            return Plan("lookup", data)
        if kind == "ask":
            return None
        if kind == "choose":
            m = re.fullmatch(
                r"([123一二三いちにさん]+)(?:番目?|つ目)(?:を|で)?(?:開いて|お願い(?:します)?)?(?:ください)?",
                q,
            )
            if m:
                i = {
                    "1": 0,
                    "一": 0,
                    "いち": 0,
                    "2": 1,
                    "二": 1,
                    "に": 1,
                    "3": 2,
                    "三": 2,
                    "さん": 2,
                }.get(m[1])
                if i is not None and i < len(data):
                    return Plan("domain", data[i])
            return Plan("cancel")
        return None


def finish_request(text):
    """Return a requested effect only, never infer consent from page text."""
    q = clean(text)
    if not q or NEGATIVE.search(q) or BLOCK.search(q):
        return None
    q = re.sub(r"^(?:じゃあ|では|それでは|つぎに|次に|もう|あと)[、,]?", "", q)
    m = re.fullmatch(
        r"(.{0,32}?)(?:を|は)?[、,]?(終了(?:させて|して|しといて|しておいて)|閉じて|とじて|クローズして)"
        + END,
        q,
    )
    if not m:
        return None
    target = m[1]
    effect = "quit_app" if m[2].startswith("終了") else "close_window"
    if effect == "quit_app" and re.search(
        "ウィンドウ|ウインドウ|タブ|ページ|画面", target
    ):
        return None
    if re.fullmatch(
        r"(?:それ|これ|その|この|さっきの|先ほどの|今の|手前の|今開いている|さっき開いた)(?:アプリ|ブラウザ|ウィンドウ|ウインドウ|画面)?",
        target,
    ):
        return effect, ""
    return (effect, target) if target else None
