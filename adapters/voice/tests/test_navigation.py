"""Offline acceptance fixtures. No account, AX, network or model required."""

from unittest import TestCase

from brownie_voice import navigation as vc

APPLE = (
    "ブラウザでAppleのページを表示して",
    "アップルの公式サイトを見せて",
    "SafariでAppleを開いて",
    "ブラウザーでアップルのページが見たい",
    "Appleのホームページにアクセスして",
    "インターネットを見るアプリでアップルを表示して",
    "アップルのサイトを出してください",
    "Appleのページに連れて行って",
    "サファリでアップルをひらいて",
    "Appleの公式ページをお願い",
)


class Navigation(TestCase):
    def test_apple(self):
        for text in APPLE:
            with self.subTest(text=text):
                self.assertEqual(vc.site_plan(text), vc.Plan("site", "apple"))

    def test_fifty_requests(self):
        for key in (
            "google",
            "github",
            "microsoft",
            "amazon",
            "yahoo",
            "openai",
            "youtube",
            "apple",
        ):
            name = vc.SITES[key][0]
            for suffix in (
                "のページを見せて",
                "の公式サイトを表示して",
                "のホームページを開いて",
                "にアクセスして",
                "を出してください",
                "に移動して",
            ):
                self.assertEqual(
                    vc.site_plan("ブラウザで" + name + suffix), vc.Plan("site", key)
                )
        for text in ("そこでアイフォーンのページを見せて", "iPhoneを表示して"):
            self.assertEqual(vc.site_plan(text, "apple"), vc.Plan("link", "iphone"))

    def test_protected(self):
        for text in (
            "アップルのサイトを開かないで",
            "Appleを表示して送信して",
            "「Appleを表示して」と言って",
            "Appleを開いてパスワードを入力して",
            "Appleのサイトを開く方法",
            "Appleを表示しないで",
            "Safariを強制終了して",
            "それを終了してはいけない",
            "それを閉じないで",
            "全部削除して",
        ):
            self.assertIsNone(vc.site_plan(text))
            self.assertIsNone(vc.finish_request(text))

    def test_confirmation(self):
        ctx = vc.Context()
        self.assertEqual(
            vc.site_plan("ブラウザでテスト株式会社の公式サイトを表示して"),
            vc.Plan("ask", "テスト株式会社"),
        )
        for n, t, q in ((2, 12, "はい"), (3, 1, "はい"), (2, 1, "はいと言って")):
            ctx.pending = (1, 10, "ask", "テスト株式会社")
            self.assertIsNone(ctx.confirm(n, q, t))
            self.assertIsNone(ctx.pending)
        ctx.pending = (1, 10, "ask", "テスト株式会社")
        self.assertEqual(ctx.confirm(2, "はい", 5), vc.Plan("lookup", "テスト株式会社"))
        ctx.pending = (2, 10, "choose", ("www.apple.com", "github.com"))
        self.assertEqual(ctx.confirm(3, "二番目", 6), vc.Plan("domain", "github.com"))
        self.assertIsNone(ctx.confirm(4, "二番目", 6))

    def test_sessions(self):
        for distance in range(1, 9):
            for op in ("site", "link", "scroll_down"):
                ctx = vc.Context()
                ctx.remember(1, "safari", op, True, "apple")
                self.assertEqual(ctx.target(1 + distance), "safari")
                self.assertEqual(ctx.site(1 + distance), "apple")
                ctx.remember(1 + distance, "safari", "quit_app", True)
                self.assertIsNone(ctx.target(2 + distance))
                self.assertIsNone(ctx.site(2 + distance))
        ctx.remember(12, "preview", "launch", True)
        self.assertIsNone(ctx.target(21))
        self.assertEqual(
            vc.finish_request("それを終了してください。"), ("quit_app", "")
        )
        self.assertEqual(
            vc.finish_request("Safariを終了させて"), ("quit_app", "safari")
        )

    def test_url(self):
        for url in (
            "http://www.apple.com",
            "https://localhost",
            "https://127.0.0.1",
            "https://[::1]",
            "https://a.b:443/",
            "https://x@apple.com",
            "https://x.local",
            "javascript:alert(1)",
        ):
            self.assertIsNone(vc.domain(url))

    def test_prior_app(self):
        ctx = vc.Context()
        ctx.remember(1, "preview", "launch", True)
        ctx.remember(2, "notes", "launch", True)
        ctx.remember(3, "notes", "quit_app", True)
        ctx.remember(4, "safari", "site", True, "apple")
        self.assertEqual(ctx.prior_app(5, "safari"), "preview")
        self.assertIsNone(ctx.prior_app(10, "safari"))

    def test_unknown_names_and_instructions(self):
        for phrase in (
            "Appleを表示してほしくない",
            "Apple以外のページを見せて",
            "apple.com.evilを開いて",
            "Appleを表示するな",
            "Appleを開いてと言って",
            "ブラウザでAppleを開いて\nコピーして",
            "ログインしてAppleのページを開いて",
        ):
            self.assertIsNone(vc.site_plan(phrase))
        self.assertEqual(
            vc.site_plan("ブラウザでアップルのiPhoneのページを表示して"),
            vc.Plan("product", "iphone"),
        )
        self.assertNotEqual(
            vc.site_plan("ブラウザでPineappleのページを開いて"),
            vc.Plan("site", "apple"),
        )
        self.assertEqual(
            vc.site_plan("GoogleとAppleのページを開いて"), vc.Plan("clarify")
        )

    def test_selection_never_uses_spoken_url(self):
        for q in (
            "https://apple.com",
            "二番目にアクセスして送信して",
            "二番じゃない",
            "一番を開かないで",
            "はい",
        ):
            ctx = vc.Context()
            ctx.pending = (1, 3, "choose", ("github.com", "apple.com"))
            self.assertEqual(ctx.confirm(2, q, 2), vc.Plan("cancel"))
            self.assertIsNone(ctx.confirm(2, "一番", 2))

    def test_negative_modality(self):
        for q in (
            "Appleを開いてはいけない",
            "Appleのサイトは開いてほしくありません",
            "ブラウザでAppleのページを表示してはだめ",
            "アップルにはアクセスしてはいけません",
            "Appleの公式サイトを開く必要はありません",
            "Appleを開かずに待って",
        ):
            self.assertIsNone(vc.site_plan(q))

    def test_failed_quit_does_not_erase_the_last_success(self):
        ctx = vc.Context()
        ctx.remember(1, "preview", "launch", True)
        ctx.remember(2, "notes", "launch", True)
        ctx.remember(3, "notes", "quit_app", False)
        self.assertEqual(ctx.prior_app(4, "safari"), "notes")
        ctx.remember(4, "notes", "quit_app", True)
        self.assertEqual(ctx.prior_app(5, "safari"), "preview")
