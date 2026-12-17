//! Staff guide ("Hướng dẫn") and "Hỏi Pema" search, embedded demo articles, and actions.
//!
//! Ported 1:1 from `pema/clinic/actions/{guide_text,seed_guide,guide}.py`.

pub mod actions;
pub mod guide_text;
pub mod seed_guide;

pub use actions::{
    ask, ask_guide, get_article, list_articles, normalized_tags, save_article, set_tags,
    ASK_BODY_CHARS, ASK_HITS, BODY_MAX, HEAD_CHARS, LIST_LIMIT,
};
pub use guide_text::{
    diem_bm25, idf_bm25, question_words, rank, split_passages, summary_of, tach_tu_khoa, Passage,
    Scored, BM25_B, BM25_IDF_FLOOR, BM25_K1, MAX_QUESTION_WORDS, PASSAGE_MAX, SUMMARY_MAX,
};
pub use seed_guide::{
    seed_guide_articles, seed_guide_articles_for_clinic, seed_guide_articles_tx, GuideSeedArticle,
    ARTICLES,
};
