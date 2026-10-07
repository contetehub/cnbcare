"""The AI follows the holder of a conversation (package Z, step Z3).

New tests (no zalo-agent original). Need ``PEMA_TEST_DATABASE_URL`` (the module is marked ``db``). They cover the
acceptance of ``recipes/Z/03-Z3-handback-to-ai.md``: claim, takeover and assign pause the AI of the conversation
(``agent.threads.bot_enabled``, the one switch); "Trả lại cho AI" resumes it without a patient record and without
the care loop; a release to the queue leaves it paused; a linked patient in M's STAFF state is released in care
too (a fake), best effort; ``ai_active`` is on the conversation; the held-message notice goes to the holder or the
team group once in a while; and the race: a claim that committed before a turn starts stops the turn, a turn that
started before it finishes.

Everything is synthetic (an account called ``long``, threads with made-up ids, the demo patient P025).
"""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from typing import Any
from uuid import UUID

import pytest
from sqlalchemy import text
from sqlalchemy.engine import Engine

from pema.api.clinic_testing import record_inbound
from pema.channels.message_turn_processor import process_turn_job
from pema.channels.pipeline_testing import FakeEngine, TurnRig
from pema.clinic.actions import FakeOutboundDelivery, assignment, conversations
from pema.clinic.actions.agent_facing import ClinicAgentFacingActions
from pema.clinic.actions.assignment import CareHandbackRefusedError
from pema.clinic.actions.seed_demo import SeedResult
from pema.conversation.thread_store import ThreadStoreImpl
from pema.core.db import ClinicDatabase
from pema_contracts.actions import ActionContext
from pema_contracts.agent_turn import AgentTurnRequest, AgentTurnResult, TurnCallbacks
from pema_contracts.conversations import MessageCreate
from pema_contracts.errors import DomainError, ErrorCode
from pema_contracts.ops import AssignRequest, NotificationPayload, ReleaseRequest, TakeoverRequest
from pema_contracts.testing import InMemoryTurnQueue, new_turn_job

pytestmark = pytest.mark.db

ACCOUNT = "long"
CHANNEL = "zalo_bot"  # the channel of ``record_inbound`` (the account must be one of that channel)


# ------------------------------------------------------------------------------------------ helpers
def one(admin: Engine, sql: str, **params: Any) -> Any:
    with admin.connect() as conn:
        return conn.execute(text(sql), params).scalar()


def rows(admin: Engine, sql: str, **params: Any) -> list[Any]:
    with admin.connect() as conn:
        return list(conn.execute(text(sql), params).all())


def switch(admin: Engine, thread: str, account: str = ACCOUNT) -> bool | None:
    """``agent.threads.bot_enabled`` of the thread, ``None`` when there is no row."""
    return one(
        admin,
        "SELECT bot_enabled FROM agent.threads WHERE account_id = :a AND thread_id = :t",
        a=account,
        t=thread,
    )


def holder_of(admin: Engine, conversation_id: UUID) -> UUID | None:
    return one(admin, "SELECT assigned_user_id FROM clinic.conversation WHERE id = :c", c=conversation_id)


def notices(admin: Engine, conversation_id: UUID) -> list[Any]:
    return rows(
        admin,
        "SELECT recipient_kind, recipient_user_id, payload, state FROM clinic.notification_outbox "
        "WHERE conversation_id = :c AND kind = 'inbound.held' ORDER BY created_at",
        c=conversation_id,
    )


class FakeCare:
    """The ``CareHandback`` seam with package M's STAFF state under the test's control."""

    def __init__(self, *, staff_state: bool = True, refuses: bool = False, breaks: bool = False) -> None:
        self.staff_state = staff_state
        self.refuses = refuses
        self.breaks = breaks
        self.released: list[tuple[UUID, str]] = []

    async def is_staff_state(self, ctx: ActionContext, patient_id: UUID) -> bool:
        if self.breaks:
            raise RuntimeError("care store down")
        return self.staff_state

    async def release_to_auto(self, ctx: ActionContext, patient_id: UUID, note: str) -> None:
        if self.refuses:
            raise CareHandbackRefusedError("InvalidTransitionError")
        self.released.append((patient_id, note))


Conversation = tuple[UUID, str]
"""(conversation id, thread id)"""


@pytest.fixture
def make_conversation(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any
) -> Callable[..., Any]:
    """``await make_conversation(thread="t-1", linked=False, ai=True)``: a conversation received through the
    identity ``long`` with its thread row (the AI on unless ``ai`` is False; ``thread_row=False`` leaves the
    row out)."""
    add_account(ACCOUNT, channel=CHANNEL, label="Long")

    async def make(
        *,
        thread: str,
        linked: bool = False,
        ai: bool = True,
        thread_row: bool = True,
        identity: bool = True,
    ) -> Conversation:
        uid = "demo-uid-025" if linked else f"stranger-{thread}"
        ref = await record_inbound(db, world, uid=uid, thread=thread, text="Em muốn hỏi giá (tin mẫu)")
        with admin.begin() as conn:
            if identity:
                conn.execute(
                    text("UPDATE clinic.conversation SET account_id = :a WHERE id = :c"),
                    {"a": ACCOUNT, "c": ref.conversation_id},
                )
            if thread_row:
                conn.execute(
                    text(
                        "INSERT INTO agent.threads (clinic_id, account_id, thread_id, thread_type, bot_enabled) "
                        "VALUES (:c, :a, :t, 0, :b)"
                    ),
                    {"c": world.clinic_id, "a": ACCOUNT, "t": thread, "b": ai},
                )
        return ref.conversation_id, thread

    return make


# ------------------------------------------------------------------- claim, takeover, assign pause it
async def test_a_stranger_conversation_is_answered_until_a_person_claims_it(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-claim")
    assert switch(admin, thread) is True
    before = await conversations.get_conversation(db, staff_ctx("cs.maianh"), cid)
    assert before.ai_active is True
    assert before.patient_id is None, "no patient record anywhere in the flow"

    after = await assignment.claim(db, staff_ctx("cs.maianh"), cid)

    assert after.ai_active is False
    assert switch(admin, thread) is False


async def test_the_first_reply_of_an_operator_is_a_claim_and_pauses_the_ai(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-reply")
    await conversations.send_message(
        db,
        staff_ctx("cs.maianh"),
        cid,
        MessageCreate(text="Chào bạn (tin mẫu)"),
        delivery=FakeOutboundDelivery(),
    )
    assert holder_of(admin, cid) is not None
    assert switch(admin, thread) is False


async def test_takeover_and_assign_keep_the_ai_paused(
    db: ClinicDatabase, admin: Engine, world: SeedResult, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-takeover")
    await assignment.claim(db, staff_ctx("cs.maianh"), cid)
    out = await assignment.takeover(db, staff_ctx("cs.thu"), cid, TakeoverRequest(reason="Em nhận giúp chị"))
    assert (out.assigned_user_id, out.ai_active) == (world.users["cs.thu"], False)
    assert switch(admin, thread) is False

    # an owner puts a colleague on a conversation the AI is still answering: it is paused from then on
    other, other_thread = await make_conversation(thread="t-assign")
    assert switch(admin, other_thread) is True
    assigned = await assignment.assign(
        db, staff_ctx("manager"), other, AssignRequest(user_id=world.users["cs.thu"])
    )
    assert assigned.ai_active is False
    assert switch(admin, other_thread) is False


async def test_pausing_creates_the_thread_row_when_the_identity_is_known_but_the_thread_is_not(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-no-row", thread_row=False)
    assert switch(admin, thread) is None
    unheld = await conversations.get_conversation(db, staff_ctx("cs.maianh"), cid)
    assert unheld.ai_active is True, "no thread and nobody holds it: the AI may answer"

    claimed = await assignment.claim(db, staff_ctx("cs.maianh"), cid)

    assert claimed.ai_active is False
    assert switch(admin, thread) is False, "the first message of the customer is not answered either"


async def test_a_legacy_conversation_without_an_identity_is_found_through_the_customer_accounts(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-legacy", identity=False)
    assert one(admin, "SELECT account_id FROM clinic.conversation WHERE id = :c", c=cid) is None

    claimed = await assignment.claim(db, staff_ctx("cs.maianh"), cid)

    assert claimed.ai_active is False
    assert switch(admin, thread) is False


# ------------------------------------------------------------------------------- hand back to the AI
async def test_release_to_the_queue_leaves_the_ai_paused_and_a_new_claim_keeps_it_paused(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-queue")
    mai = staff_ctx("cs.maianh")
    await assignment.claim(db, mai, cid)

    waiting = await assignment.release(db, mai, cid)
    assert waiting.assigned_user_id is None
    assert waiting.ai_active is False, "the conversation waits in Chờ nhận; nobody talks"
    assert switch(admin, thread) is False

    again = await assignment.claim(db, staff_ctx("cs.thu"), cid)
    assert again.ai_active is False
    assert switch(admin, thread) is False


async def test_release_to_the_ai_resumes_it_for_a_stranger_without_a_patient_and_without_care(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-handback")
    mai = staff_ctx("cs.maianh")
    await assignment.claim(db, mai, cid)

    out = await assignment.release(db, mai, cid, ReleaseRequest(to_agent=True, note="Khách đã yên tâm"))

    assert (out.assigned_user_id, out.ai_active) == (None, True)
    assert switch(admin, thread) is True
    last = rows(
        admin,
        'SELECT kind, reason FROM clinic.conversation_assignment WHERE conversation_id = :c ORDER BY "at", id',
        c=cid,
    )[-1]
    assert (last.kind, last.reason) == ("release", "Khách đã yên tâm")
    (group,) = rows(
        admin,
        "SELECT payload FROM clinic.notification_outbox WHERE conversation_id = :c AND kind = 'assignment.release'",
        c=cid,
    )
    assert "trợ lý" in group.payload["summary"]


async def test_a_conversation_that_waits_in_the_queue_can_be_handed_to_the_ai(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-queue-ai")
    mai = staff_ctx("cs.maianh")
    await assignment.claim(db, mai, cid)
    await assignment.release(db, mai, cid)  # to the queue: still paused
    assert switch(admin, thread) is False

    out = await assignment.release(db, staff_ctx("cs.thu"), cid, ReleaseRequest(to_agent=True))

    assert (out.assigned_user_id, out.ai_active) == (None, True)
    assert switch(admin, thread) is True


async def test_handing_an_already_answered_conversation_to_the_ai_changes_nothing(
    db: ClinicDatabase, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, _ = await make_conversation(thread="t-noop")
    before = await conversations.get_conversation(db, staff_ctx("cs.maianh"), cid)
    after = await assignment.release(db, staff_ctx("cs.maianh"), cid, ReleaseRequest(to_agent=True))
    assert after.assignment_version == before.assignment_version
    assert after.ai_active is True


async def test_only_the_holder_or_a_manager_hands_a_held_conversation_to_the_ai(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-lock")
    await assignment.claim(db, staff_ctx("cs.maianh"), cid)
    with pytest.raises(DomainError) as locked:
        await assignment.release(db, staff_ctx("cs.thu"), cid, ReleaseRequest(to_agent=True))
    assert locked.value.code is ErrorCode.THREAD_LOCKED
    assert switch(admin, thread) is False

    freed = await assignment.release(db, staff_ctx("manager"), cid, ReleaseRequest(to_agent=True))
    assert freed.ai_active is True


async def test_a_linked_patient_in_the_staff_state_is_released_in_care_too(
    db: ClinicDatabase, admin: Engine, world: SeedResult, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-care", linked=True)
    mai = staff_ctx("cs.maianh")
    await assignment.claim(db, mai, cid)
    care = FakeCare(staff_state=True)

    out = await assignment.release(db, mai, cid, ReleaseRequest(to_agent=True, note="Xong rồi"), care=care)

    assert out.ai_active is True
    assert care.released == [(world.patients["P025"], "Xong rồi")]
    assert switch(admin, thread) is True


async def test_care_is_best_effort_it_never_undoes_the_hand_back_to_the_ai(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    mai = staff_ctx("cs.maianh")
    request = ReleaseRequest(to_agent=True)
    for key, care in (
        ("refuses", FakeCare(refuses=True)),
        ("not-staff", FakeCare(staff_state=False)),
        ("breaks", FakeCare(breaks=True)),
        ("unwired", None),
    ):
        cid, thread = await make_conversation(thread=f"t-best-effort-{key}", linked=True)
        await assignment.claim(db, mai, cid)
        out = await assignment.release(db, mai, cid, request, care=care)
        assert (out.assigned_user_id, out.ai_active) == (None, True), key
        assert switch(admin, thread) is True, key
        if care is not None:
            assert care.released == [], key


async def test_a_stranger_conversation_ignores_the_care_loop_even_when_it_is_wired(
    db: ClinicDatabase, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, _ = await make_conversation(thread="t-stranger-care")
    mai = staff_ctx("cs.maianh")
    await assignment.claim(db, mai, cid)
    care = FakeCare(staff_state=True)
    out = await assignment.release(db, mai, cid, ReleaseRequest(to_agent=True), care=care)
    assert out.ai_active is True
    assert care.released == [], "no patient: nothing to release there"


async def test_the_end_of_a_shift_with_nobody_on_duty_leaves_the_conversation_paused_in_the_queue(
    db: ClinicDatabase, admin: Engine, world: SeedResult, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-shift")
    await assignment.claim(db, staff_ctx("cs.maianh"), cid)

    result = await assignment.end_shift(db, staff_ctx("manager"), world.users["cs.maianh"])

    assert result.to_queue == 1
    assert holder_of(admin, cid) is None
    assert switch(admin, thread) is False


# ------------------------------------------------------------- one switch: the admin page and the Inbox
async def test_the_admin_thread_switch_and_the_inbox_state_are_the_same_field(
    db: ClinicDatabase, admin: Engine, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-same-field")
    store = ThreadStoreImpl(db)
    clinic_id = one(admin, "SELECT clinic_id FROM clinic.conversation WHERE id = :c", c=cid)
    assert await store.find_conversation_ids(clinic_id, ACCOUNT, thread) == [cid]

    await store.set_bot_enabled(clinic_id, ACCOUNT, thread, False)
    paused = await conversations.get_conversation(db, staff_ctx("cs.maianh"), cid)
    assert paused.ai_active is False

    await store.set_bot_enabled(clinic_id, ACCOUNT, thread, True)
    resumed = await conversations.get_conversation(db, staff_ctx("cs.maianh"), cid)
    assert resumed.ai_active is True


async def test_the_list_carries_ai_active_for_every_row(
    db: ClinicDatabase, staff_ctx: Any, make_conversation: Any
) -> None:
    quiet, _ = await make_conversation(thread="t-list-quiet", ai=False)
    talking, _ = await make_conversation(thread="t-list-talking")
    page = await conversations.list_conversations(db, staff_ctx("cs.maianh"), limit=200)
    by_id = {item.id: item.ai_active for item in page.items}
    assert (by_id[quiet], by_id[talking]) == (False, True)


# --------------------------------------------------------------------- inbound while the AI is paused
async def test_a_customer_message_while_paused_notifies_the_holder_once_in_a_while(
    db: ClinicDatabase, admin: Engine, world: SeedResult, staff_ctx: Any, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-held", ai=False)
    await assignment.claim(db, staff_ctx("cs.maianh"), cid)
    assert notices(admin, cid) == []

    await record_inbound(
        db, world, uid="stranger-t-held", thread=thread, account_id=ACCOUNT, text="Em hỏi thêm (tin mẫu)"
    )
    await record_inbound(
        db, world, uid="stranger-t-held", thread=thread, account_id=ACCOUNT, text="Còn ai không (tin mẫu)"
    )

    (note,) = notices(admin, cid)
    assert (note.recipient_kind, note.recipient_user_id, note.state) == (
        "user",
        world.users["cs.maianh"],
        "pending",
    )
    payload = NotificationPayload.model_validate(note.payload)
    assert payload.event.value == "inbound_held"
    assert payload.deep_link == f"/inbox?conversation={cid}"
    assert payload.to_user_id == world.users["cs.maianh"]
    assert set(note.payload) == {
        "event",
        "short_code",
        "identity_label",
        "urgency",
        "summary",
        "deep_link",
        "from_user_id",
        "to_user_id",
    }
    assert "Em hỏi thêm" not in str(note.payload), "never the text of a message"


async def test_a_customer_message_while_paused_in_the_queue_tells_the_team_group(
    db: ClinicDatabase, admin: Engine, world: SeedResult, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-queue-note", ai=False)
    await record_inbound(
        db, world, uid="stranger-t-queue-note", thread=thread, account_id=ACCOUNT, text="Alo (tin mẫu)"
    )
    (note,) = notices(admin, cid)
    assert (note.recipient_kind, note.recipient_user_id) == ("team_group", None)


async def test_no_notice_while_the_ai_answers(
    db: ClinicDatabase, admin: Engine, world: SeedResult, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-answered")
    await record_inbound(
        db, world, uid="stranger-t-answered", thread=thread, account_id=ACCOUNT, text="Alo (tin mẫu)"
    )
    assert notices(admin, cid) == []


async def test_the_notice_function_runs_as_the_worker_role_too(
    db: ClinicDatabase, admin: Engine, world: SeedResult, worker_db: ClinicDatabase, make_conversation: Any
) -> None:
    cid, thread = await make_conversation(thread="t-worker-role", ai=False)
    queued = await ClinicAgentFacingActions(worker_db).notify_inbound_held(ACCOUNT, thread)
    assert queued == 1
    assert len(notices(admin, cid)) == 1
    assert await ClinicAgentFacingActions(worker_db).notify_inbound_held(ACCOUNT, thread) == 0, "five minutes"
    assert await ClinicAgentFacingActions(worker_db).notify_inbound_held(ACCOUNT, "nobody-knows-this") == 0


# ------------------------------------------------------------------------------------------- the race
THREAD = "t-race"


async def _rig(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any, script: Any = None
) -> tuple[TurnRig, UUID, _RealSwitch, list[tuple[str, str]]]:
    """A turn rig whose account is a real identity, whose conversation is real and whose switch is read from
    the database (the worker reads ``agent.threads`` the same way)."""
    rig = TurnRig.create(engine=FakeEngine(script=script) if script else FakeEngine())
    add_account(rig.config.id, channel="zalo_personal", label="Long")
    ref = await record_inbound(db, world, uid="stranger-race", thread=THREAD, text="Em hỏi giá (tin mẫu)")
    with admin.begin() as conn:
        conn.execute(
            text("UPDATE clinic.conversation SET account_id = :a WHERE id = :c"),
            {"a": rig.config.id, "c": ref.conversation_id},
        )
        conn.execute(
            text(
                "INSERT INTO agent.threads (clinic_id, account_id, thread_id, thread_type, bot_enabled) "
                "VALUES (:c, :a, :t, 0, true)"
            ),
            {"c": world.clinic_id, "a": rig.config.id, "t": THREAD},
        )
    told: list[tuple[str, str]] = []

    async def notify_held(account_id: str, thread_id: str) -> int:
        told.append((account_id, thread_id))
        return 1

    real = _RealSwitch(ThreadStoreImpl(db), world.clinic_id)
    rig.services.thread_switch = real
    rig.services.notify_held = notify_held
    return rig, ref.conversation_id, real, told


class _RealSwitch:
    """``ThreadSwitch`` over the real store, for the clinic of the test database (the rig's own clinic id is a
    fake one)."""

    def __init__(self, store: ThreadStoreImpl, clinic_id: UUID) -> None:
        self._store = store
        self._clinic_id = clinic_id

    async def is_bot_enabled(self, clinic_id: UUID, account_id: str, thread_id: str) -> bool:
        return await self._store.is_bot_enabled(self._clinic_id, account_id, thread_id)


async def _job(rig: TurnRig, text_: str, msg_id: str) -> Any:
    msg = await rig.receive(text_, msg_id, thread_id=THREAD)
    job = new_turn_job(rig.clinic_id, msg)
    return job.model_copy(update={"account_id": rig.config.id, "thread_id": THREAD})


async def test_a_claim_that_committed_before_the_turn_starts_stops_the_turn(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any, staff_ctx: Any
) -> None:
    rig, cid, _, told = await _rig(db, admin, world, add_account)
    queue = InMemoryTurnQueue()
    job = await _job(rig, "Em hỏi giá", "m1")  # the router decided "answer": the AI was on

    await assignment.claim(db, staff_ctx("cs.maianh"), cid)  # ...then a person claimed
    await process_turn_job(rig.services, queue, job)

    assert rig.engine.requests == [], "no AI turn starts after the claim committed"
    assert rig.api.sent == []
    assert queue.acked == [job.job_id]
    assert queue.nacked == []
    assert told == [(rig.config.id, THREAD)], "the holder is told, best effort"
    # the message itself was recorded at receipt and stays in the history for the person to read
    assert [role for role, _ in rig.conversation.contents(rig.config.id, THREAD)] == ["user"]


async def test_a_turn_that_started_before_the_claim_finishes_and_the_next_one_does_not_start(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any, staff_ctx: Any
) -> None:
    started = asyncio.Event()
    go_on = asyncio.Event()

    async def script(request: AgentTurnRequest, callbacks: TurnCallbacks | None) -> AgentTurnResult:
        started.set()
        await go_on.wait()
        return AgentTurnResult(text="Dạ, em xin phép trả lời")

    rig, cid, _, _ = await _rig(db, admin, world, add_account, script=script)
    queue = InMemoryTurnQueue()
    first = await _job(rig, "Em hỏi giá", "m1")
    running = asyncio.create_task(process_turn_job(rig.services, queue, first))
    await asyncio.wait_for(started.wait(), timeout=5)

    await assignment.claim(db, staff_ctx("cs.maianh"), cid)  # while the turn is in the model call
    go_on.set()
    await asyncio.wait_for(running, timeout=5)
    assert rig.sent_texts() == ["Dạ, em xin phép trả lời"], "the turn that began before the claim finishes"

    second = await _job(rig, "Có ai không", "m2")
    await process_turn_job(rig.services, queue, second)
    assert len(rig.engine.requests) == 1, "no turn starts after the claim committed"
    assert queue.acked == [first.job_id, second.job_id]


async def test_after_the_hand_back_the_next_inbound_gets_an_ai_answer_again(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any, staff_ctx: Any
) -> None:
    rig, cid, _, _ = await _rig(db, admin, world, add_account)
    queue = InMemoryTurnQueue()
    mai = staff_ctx("cs.maianh")
    await assignment.claim(db, mai, cid)
    quiet = await _job(rig, "Em hỏi giá", "m1")
    await process_turn_job(rig.services, queue, quiet)
    assert rig.engine.requests == []

    await assignment.release(db, mai, cid, ReleaseRequest(to_agent=True))
    again = await _job(rig, "Có ai không", "m2")
    await process_turn_job(rig.services, queue, again)

    assert len(rig.engine.requests) == 1
    assert rig.sent_texts() == ["ok"]


async def test_a_failing_notice_never_blocks_the_dropped_job(
    db: ClinicDatabase, admin: Engine, world: SeedResult, add_account: Any, staff_ctx: Any
) -> None:
    rig, cid, _, _ = await _rig(db, admin, world, add_account)

    async def broken(account_id: str, thread_id: str) -> int:
        raise RuntimeError("outbox down")

    rig.services.notify_held = broken
    queue = InMemoryTurnQueue()
    job = await _job(rig, "Em hỏi giá", "m1")
    await assignment.claim(db, staff_ctx("cs.maianh"), cid)

    await process_turn_job(rig.services, queue, job)

    assert queue.acked == [job.job_id]
    assert queue.nacked == []
    assert rig.engine.requests == []
