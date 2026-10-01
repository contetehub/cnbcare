"""Word lists used by the PII detectors. Everything is stored folded (no diacritics, lowercase)."""

from __future__ import annotations

# Common Vietnamese family names. Used with capitalisation (or, for a short unambiguous subset,
# with a typical middle name) to spot full names.
SURNAMES: frozenset[str] = frozenset(
    {
        "nguyen", "tran", "le", "pham", "hoang", "huynh", "phan", "vu", "vo", "dang", "bui", "do", "ho",
        "ngo", "duong", "ly", "dinh", "dao", "trinh", "luong", "mai", "ta", "cao", "lam", "doan",
        "truong", "ha", "thai", "to", "chau", "trieu", "quach", "kieu", "luu", "phung", "tang", "chu",
        "diep", "la", "mac", "giang", "khuc", "doan", "banh", "thach", "than", "ton",
        "vuong", "lai", "tong", "nghiem", "ninh", "bach", "chung",
    }
)  # fmt: skip

# Surnames that are almost never an ordinary word once folded, so a lowercase / unaccented
# "nguyen van a" can be recognised without capital letters. Requires a middle-name token next.
STRONG_SURNAMES: frozenset[str] = frozenset({"nguyen", "tran", "pham", "huynh", "hoang", "phan"})

MIDDLE_NAMES: frozenset[str] = frozenset(
    {
        "thi", "van", "huu", "duc", "minh", "ngoc", "quoc", "thanh", "hong", "kim", "anh", "thu", "bao",
        "gia", "xuan", "hoai", "thuy", "my", "tuan", "hai", "hoa", "lan", "phuong", "dinh", "cong",
        "khanh", "diem", "trung", "tien", "viet", "dang", "quang", "bich", "mai", "ha", "nhat", "thao",
    }
)  # fmt: skip

# Words that end a name or an address fragment (so we do not swallow the rest of a sentence).
STOP_WORDS: frozenset[str] = frozenset(
    {
        "va", "bi", "muon", "o", "tai", "thuoc", "sdt", "so", "dien", "thoai", "email", "mail", "em",
        "toi", "minh", "anh", "chi", "con", "nen", "can", "dang", "vua", "xin", "hoi", "kham", "gap",
        "de", "cho", "la", "ma", "nhung", "nhe", "a", "nha", "voi", "nay", "do", "ben", "gan", "ngay",
        "sang", "chieu", "lien", "he", "goi", "nhan", "tin", "zalo", "cam", "on", "vang", "da", "khong",
        "co", "bac", "si", "bs", "dat", "lich", "hen", "luc", "gio", "vao", "sau", "truoc", "khi", "hom",
        "tuan", "thang", "dung", "cung", "rat", "qua", "lam", "giup", "gi", "nao", "day", "dau", "cccd",
        "cmnd", "cmt", "sinh", "tuoi", "nam", "nu", "ban", "duoc", "se", "dau", "roi", "xong", "hay",
        "hoac", "thi", "neu", "vi", "nen", "nhu",
    }
)  # fmt: skip

# Names must not stop at "thi" (middle name) or "van"; the name stop list drops them.
NAME_STOP_WORDS: frozenset[str] = STOP_WORDS - {"thi", "van", "nam", "lam", "quan"}

# Capitalised words that are not part of a person name (greetings, titles, clinic words).
CAP_STOP: frozenset[str] = frozenset(
    {
        "chao", "si", "bs", "oi", "a", "nhe", "da", "vang", "xin", "cam", "on", "phong", "kham", "pema",
        "clinic", "gi", "nao", "nay", "do", "kia", "ay", "hom", "sang", "trua", "chieu", "toi", "khong",
        "co", "la", "va", "bi", "muon", "can", "hoi", "gap", "cho", "voi", "ngay", "bac", "anh", "chi",
        "em", "con", "cac", "ban", "da", "dieu", "duong", "benh", "nhan", "khach", "hang", "laser",
        "zalo", "tu", "ve", "o", "tai", "the",
    }
)  # fmt: skip

HONORIFICS: frozenset[tuple[str, ...]] = frozenset(
    {
        ("anh",), ("chi",), ("co",), ("chu",), ("bac",), ("di",), ("cau",), ("mo",), ("ong",), ("ba",),
        ("be",), ("me",), ("bo",), ("em",), ("con",), ("ban",), ("bs",), ("dr",), ("cu",),
        ("bac", "si"), ("dieu", "duong"), ("benh", "nhan"), ("khach", "hang"), ("nguoi", "nha"),
    }
)  # fmt: skip

STREET_MARKERS: tuple[str, ...] = (
    "dai lo", "khu pho", "duong", "pho", "ngo", "ngach", "hem", "kiet", "thon", "xom", "ap", "khom", "to",
)  # fmt: skip

# "duong" as part of a medical term (diabetes, blood sugar...) is not a street.
NOT_STREET_FOLLOWERS: frozenset[str] = frozenset(
    {"huyet", "mat", "ruot", "tieu", "ho", "truyen", "dan", "than", "thoat", "nuoc", "thuoc", "mau",
     "kinh", "sat", "tinh", "bot", "cong"}
)  # fmt: skip

DIGIT_WORDS: frozenset[str] = frozenset(
    {"khong", "linh", "mot", "hai", "ba", "bon", "nam", "sau", "bay", "tam", "chin"}
)

EMAIL_DOMAINS: tuple[str, ...] = (
    "gmail", "yahoo", "outlook", "hotmail", "icloud", "live", "msn", "protonmail", "zalo", "fpt", "vnn",
    "vnpt", "mycolor",
)  # fmt: skip

ID_CUES: tuple[str, ...] = (
    "cccd", "cmnd", "cmt", "can cuoc cong dan", "can cuoc", "chung minh nhan dan", "chung minh thu",
    "chung minh", "so dinh danh", "dinh danh ca nhan", "ho chieu", "passport",
)  # fmt: skip
