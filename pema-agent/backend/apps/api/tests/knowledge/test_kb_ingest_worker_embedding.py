"""The new step of the ingest worker: embed the chunks after extraction (bge-m3 through ``EmbeddingClient``).
No original - zalo-agent had no vectors. Everything runs with FAKE clients."""

from __future__ import annotations

from pathlib import Path

import pytest

from pema.knowledge.embedding_client import EmbeddingError, HashingEmbeddingClient
from pema.knowledge.kb_ingest_worker import CaiDatIngest, KbIngestWorker
from pema.knowledge.kb_source_store import lay_nguon, tao_nguon
from pema.knowledge.kb_test_support import KbHarness
from pema_contracts.knowledge import KB_EMBEDDING_DIMENSIONS

pytestmark = pytest.mark.db

CAI_DAT = CaiDatIngest(tran_lan_thu=2, co_doan_toi_da=1200, chong_lan=10, han_ms=60_000, tran_ram_mb=192)


class DownEmbedder:
    @property
    def dimensions(self) -> int:
        return KB_EMBEDDING_DIMENSIONS

    async def embed(self, texts: list[str]) -> list[list[float]]:
        raise EmbeddingError("máy embedding đang tắt")


async def test_the_worker_stores_one_vector_per_chunk_when_an_embedder_is_configured(
    kb: KbHarness, tmp_path: Path
) -> None:
    """có embedder thì mỗi đoạn có đúng một vector 1024 chiều"""
    async with kb.session() as s:
        n = await tao_nguon(
            s,
            kb.clinic_id,
            ten="Sau laser",
            loai="text",
            noi_dung_goc="# Da\n\nTránh nắng.\n\n# Thuốc\n\nThoa kem.",
        )
    await KbIngestWorker(
        kb.db, data_dir=tmp_path, embedder=HashingEmbeddingClient(), cai_dat=CAI_DAT
    ).xu_ly_mot_vong()
    assert (
        kb.kb_database.scalar("SELECT status FROM agent.kb_document WHERE id = :id", {"id": n.id})
        == "san_sang"
    )
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NOT NULL") == 2
    assert (
        kb.kb_database.scalar("SELECT vector_dims(embedding) FROM agent.kb_chunk LIMIT 1")
        == KB_EMBEDDING_DIMENSIONS
    )


async def test_a_down_embedding_service_does_not_fail_the_source_chunks_are_stored_without_vectors(
    kb: KbHarness, tmp_path: Path
) -> None:
    """máy embedding tắt: nguồn vẫn san_sang, đoạn lưu không có vector (từ khóa vẫn tìm được)"""
    async with kb.session() as s:
        n = await tao_nguon(s, kb.clinic_id, ten="x", loai="text", noi_dung_goc="# A\n\nthân bài")
    await KbIngestWorker(kb.db, data_dir=tmp_path, embedder=DownEmbedder(), cai_dat=CAI_DAT).xu_ly_mot_vong()
    async with kb.session() as s:
        sau = await lay_nguon(s, kb.clinic_id, n.id)
    assert sau is not None
    assert sau.trang_thai == "san_sang"
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 1


async def test_a_successful_pass_clears_the_old_error_text_of_a_source_that_failed_before(
    kb: KbHarness, tmp_path: Path
) -> None:
    """(thêm) xử lý xong thì xóa câu lỗi cũ - không để nguồn san_sang mang lỗi của lần trước"""
    async with kb.session() as s:
        n = await tao_nguon(s, kb.clinic_id, ten="x", loai="text", noi_dung_goc="# A\n\nthân bài")
    kb.kb_database.execute("UPDATE agent.kb_document SET error = 'lỗi cũ' WHERE id = :id", {"id": n.id})
    await KbIngestWorker(kb.db, data_dir=tmp_path, cai_dat=CAI_DAT).xu_ly_mot_vong()
    assert kb.kb_database.scalar("SELECT error FROM agent.kb_document WHERE id = :id", {"id": n.id}) == ""


class SwitchableEmbedder:
    """Fails while ``up`` is False, then answers like the hashing fake (an Ollama that starts late)."""

    def __init__(self) -> None:
        self.up = False
        self.calls = 0
        self._real = HashingEmbeddingClient()

    @property
    def dimensions(self) -> int:
        return KB_EMBEDDING_DIMENSIONS

    async def embed(self, texts: list[str]) -> list[list[float]]:
        self.calls += 1
        if not self.up:
            raise EmbeddingError("máy embedding đang tắt")
        return await self._real.embed(texts)


async def _nguon_hai_doan(kb: KbHarness, ten: str = "Sau laser") -> str:
    async with kb.session() as s:
        n = await tao_nguon(
            s,
            kb.clinic_id,
            ten=ten,
            loai="text",
            noi_dung_goc="# Da\n\nTránh nắng.\n\n# Thuốc\n\nThoa kem.",
        )
    return n.id


async def test_backfill_fills_the_chunks_stored_without_vectors_once_the_embedder_recovers(
    kb: KbHarness, tmp_path: Path
) -> None:
    """ingest khi máy embedding tắt -> đoạn không vector; khi máy chạy lại, nhúng bù điền đủ vector, nguồn vẫn san_sang"""
    embedder = SwitchableEmbedder()
    worker = KbIngestWorker(kb.db, data_dir=tmp_path, embedder=embedder, cai_dat=CAI_DAT)
    await _nguon_hai_doan(kb)
    await worker.xu_ly_mot_vong()
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 2

    assert await worker.nhung_bu_vector() == 0, "the service is still down: nothing is filled, nothing raises"
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 2

    embedder.up = True
    assert await worker.nhung_bu_vector() == 2
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 0
    assert (
        kb.kb_database.scalar("SELECT vector_dims(embedding) FROM agent.kb_chunk LIMIT 1")
        == KB_EMBEDDING_DIMENSIONS
    )
    assert await worker.nhung_bu_vector() == 0, "idempotent: nothing left to fill"
    calls = embedder.calls
    assert await worker.nhung_bu_vector() == 0
    assert embedder.calls == calls, "no chunk without a vector: the embedder is not even asked"


async def test_backfill_respects_the_batch_limit(kb: KbHarness, tmp_path: Path) -> None:
    """mỗi lượt chỉ nhúng bù tối đa `gioi_han` đoạn; lượt sau nhúng tiếp phần còn lại"""
    embedder = SwitchableEmbedder()
    worker = KbIngestWorker(kb.db, data_dir=tmp_path, embedder=embedder, cai_dat=CAI_DAT)
    await _nguon_hai_doan(kb)
    await worker.xu_ly_mot_vong()
    embedder.up = True
    assert await worker.nhung_bu_vector(1) == 1
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 1
    assert await worker.nhung_bu_vector(1) == 1
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 0


async def test_backfill_embeds_the_same_text_as_ingest_would_have(kb: KbHarness, tmp_path: Path) -> None:
    """vector nhúng bù bằng đúng văn bản (tên nguồn + tiêu đề + nội dung) như lúc ingest bình thường"""
    bu = SwitchableEmbedder()
    worker_bu = KbIngestWorker(kb.db, data_dir=tmp_path, embedder=bu, cai_dat=CAI_DAT)
    await _nguon_hai_doan(kb)
    await worker_bu.xu_ly_mot_vong()
    bu.up = True
    await worker_bu.nhung_bu_vector()
    bu_vectors = kb.kb_database.scalar(
        "SELECT string_agg(embedding::text, '|' ORDER BY ord) FROM agent.kb_chunk"
    )

    kb.kb_database.clear_kb()
    await _nguon_hai_doan(kb)
    await KbIngestWorker(
        kb.db, data_dir=tmp_path, embedder=HashingEmbeddingClient(), cai_dat=CAI_DAT
    ).xu_ly_mot_vong()
    ngay = kb.kb_database.scalar("SELECT string_agg(embedding::text, '|' ORDER BY ord) FROM agent.kb_chunk")
    assert bu_vectors == ngay


async def test_a_pass_runs_the_backfill_but_rests_while_the_endpoint_is_down(
    kb: KbHarness, tmp_path: Path
) -> None:
    """vòng xử lý gọi nhúng bù; máy embedding tắt thì nghỉ 60 giây (không hỏi lại mỗi tick), rồi tự điền khi chạy lại"""
    embedder = SwitchableEmbedder()
    now = [1000.0]
    worker = KbIngestWorker(
        kb.db, data_dir=tmp_path, embedder=embedder, cai_dat=CAI_DAT, dong_ho=lambda: now[0]
    )
    await _nguon_hai_doan(kb)
    await worker.chay_mot_vong_an_toan()  # ingest (embedder down: 1 call) + backfill attempt (1 call)
    assert embedder.calls == 2
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 2

    embedder.up = True
    now[0] += 5  # the next tick: still resting
    await worker.chay_mot_vong_an_toan()
    assert embedder.calls == 2, "the backfill rests after a failed attempt"
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 2

    now[0] += 60
    await worker.chay_mot_vong_an_toan()
    assert kb.kb_database.scalar("SELECT count(*) FROM agent.kb_chunk WHERE embedding IS NULL") == 0
    assert kb.kb_database.scalar("SELECT status FROM agent.kb_document LIMIT 1") == "san_sang"


async def test_backfill_without_an_embedder_does_nothing(kb: KbHarness, tmp_path: Path) -> None:
    """không có embedder (test) thì nhúng bù không làm gì và không lỗi"""
    worker = KbIngestWorker(kb.db, data_dir=tmp_path, cai_dat=CAI_DAT)
    await _nguon_hai_doan(kb)
    await worker.chay_mot_vong_an_toan()
    assert await worker.nhung_bu_vector() == 0
