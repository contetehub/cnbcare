from __future__ import annotations

import json
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta, timezone
from uuid import uuid4

import pytest
from pydantic import BaseModel, ValidationError

from pema_contracts.admin import ZALO_PERSONAL_DEFAULT_DAILY_CAP
from pema_contracts.channel import (
    ChannelCapabilities,
    ChannelKind,
    ChannelPort,
    InboundMessage,
    SendResult,
    SendStatus,
)
from pema_contracts.common import VN_TZ, ApiModel, VnDatetime, now_vn
from pema_contracts.errors import ERROR_HTTP_STATUS, DomainError, ErrorCode
from pema_contracts.jobs import AiFlow, AiJobPayload, CareContextMinimal
from pema_contracts.roles import STAFF_ROLES, Role


class _Stamp(BaseModel):
    at: VnDatetime


def test_roles_are_the_six_fixed_ones() -> None:
    assert {r.value for r in Role} == {"owner", "manager", "doctor", "cs_staff", "reception", "patient"}
    assert Role.PATIENT not in STAFF_ROLES


def test_naive_datetime_is_rejected() -> None:
    with pytest.raises(ValidationError):
        _Stamp(at=datetime(2026, 9, 20, 9, 0, 0))


def test_datetime_is_normalised_to_plus_seven_and_serialised_with_offset() -> None:
    stamp = _Stamp(at=datetime(2026, 9, 20, 2, 0, 0, tzinfo=UTC))
    assert stamp.at.utcoffset() == timedelta(hours=7)
    assert json.loads(stamp.model_dump_json())["at"] == "2026-09-20T09:00:00+07:00"
    other_zone = _Stamp(at=datetime(2026, 9, 20, 9, 0, 0, tzinfo=timezone(timedelta(hours=9))))
    assert other_zone.model_dump(mode="json")["at"] == "2026-09-20T07:00:00+07:00"


def test_every_error_code_has_an_http_status() -> None:
    assert set(ERROR_HTTP_STATUS) == set(ErrorCode)
    assert ERROR_HTTP_STATUS[ErrorCode.NOT_IMPLEMENTED] == 501


def test_domain_error_maps_to_envelope() -> None:
    err = DomainError(ErrorCode.CHANNEL_DAILY_CAP_REACHED, "Đã hết hạn mức tin chủ động hôm nay.")
    body = err.to_response("req-1")
    assert err.http_status == 429
    assert body.error.code is ErrorCode.CHANNEL_DAILY_CAP_REACHED
    assert body.error.request_id == "req-1"


def test_dtos_reject_unknown_fields() -> None:
    class Probe(ApiModel):
        name: str

    with pytest.raises(ValidationError):
        Probe.model_validate({"name": "x", "surprise": 1})


def test_personal_zalo_capabilities_describe_proactive_limits() -> None:
    caps = ChannelCapabilities(
        channel=ChannelKind.ZALO_PERSONAL,
        can_send_proactive=True,
        daily_cap=ZALO_PERSONAL_DEFAULT_DAILY_CAP,
        requires_friend=True,
        min_gap_seconds=20,
        max_gap_seconds=90,
        send_window_start="08:00",
        send_window_end="18:00",
    )
    assert ZALO_PERSONAL_DEFAULT_DAILY_CAP == 60
    assert caps.can_send_proactive
    assert caps.requires_friend
    assert caps.daily_cap == 60


def test_bot_capabilities_can_say_no_proactive() -> None:
    caps = ChannelCapabilities(channel=ChannelKind.ZALO_BOT, can_send_proactive=False)
    assert caps.daily_cap is None
    assert not caps.requires_friend


class _FakeChannel:
    @property
    def kind(self) -> ChannelKind:
        return ChannelKind.ZALO_BOT

    def capabilities(self) -> ChannelCapabilities:
        return ChannelCapabilities(channel=self.kind, can_send_proactive=False)

    def verify_webhook(self, headers: Mapping[str, str], body: bytes) -> bool:
        return headers.get("x-secret") == "ok" and bool(body)

    def parse_inbound(self, update: Mapping[str, object]) -> InboundMessage | None:
        if "text" not in update:
            return None
        return InboundMessage(
            channel=self.kind,
            update_id="u1",
            conversation_ref="c1",
            sender_ref="s1",
            text=str(update["text"]),
            received_at=now_vn(),
        )

    async def send_text(self, conversation_ref: str, text: str, *, proactive: bool = False) -> SendResult:
        return SendResult(status=SendStatus.SENT, external_message_id="m1", sent_at=now_vn())


def test_channel_port_is_a_runtime_checkable_protocol() -> None:
    channel = _FakeChannel()
    assert isinstance(channel, ChannelPort)
    parsed = channel.parse_inbound({"text": "xin chào"})
    assert parsed is not None
    assert parsed.text == "xin chào"
    assert channel.parse_inbound({"event": "follow"}) is None


def test_inbound_text_is_capped_at_2000_chars() -> None:
    with pytest.raises(ValidationError):
        InboundMessage(
            channel=ChannelKind.ZALO_BOT,
            update_id="u",
            conversation_ref="c",
            sender_ref="s",
            text="x" * 2001,
            received_at=now_vn(),
        )


def test_job_payload_round_trip_has_no_identity_fields() -> None:
    payload = AiJobPayload(
        job_id=uuid4(),
        clinic_id=uuid4(),
        patient_ref="P025",
        conversation_ref=str(uuid4()),
        masked_text="Mình bị đỏ da sau laser, SĐT [PHONE].",
        care_context_minimal=CareContextMinimal(lifecycle_stage="treating", last_protocol_id="laser-co2"),
        flow=AiFlow.TRIAGE,
        deadline=datetime.now(VN_TZ) + timedelta(minutes=5),
    )
    data = json.loads(payload.model_dump_json())
    assert AiJobPayload.model_validate(data) == payload
    assert data["deadline"].endswith("+07:00")
    assert not {"full_name", "phone", "name", "email"} & set(data)
    assert not {"full_name", "phone", "name", "email"} & set(data["care_context_minimal"])
    with pytest.raises(ValidationError):
        AiJobPayload.model_validate({**data, "phone": "0900000000"})
