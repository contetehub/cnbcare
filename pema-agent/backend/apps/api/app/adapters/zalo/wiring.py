"""Builds the Zalo adapters + middleware from settings and installs them on the FastAPI app.

Called from ``app.bootstrap`` (the composition root). The business side passes its own
``InboundSink`` (persist + enqueue AI job) and ``IdentityLinkPort`` (phone/code -> patient) when it is
ready; without them inbound batches are dropped with a warning and identity verification is off.
"""

from __future__ import annotations

from datetime import timedelta

from fastapi import FastAPI

from app.adapters.zalo.bot_api import ZaloBotApiAdapter, extract_shared_phone
from app.adapters.zalo.config import BotApiConfig
from app.adapters.zalo.inbound import InboundPipeline, InboundSink, LoggingSink, ZaloWebhookRouter
from app.adapters.zalo.locks import ConversationLocks
from app.adapters.zalo.quota import SendPolicyProvider
from app.adapters.zalo.rate_limit import SlidingWindowRateLimiter
from app.adapters.zalo.verification import IdentityLinkPort, PhoneHasher, VerificationService
from pema_contracts.channel import ChannelKind


def build_bot_pipeline(
    config: BotApiConfig,
    *,
    sink: InboundSink | None = None,
    link: IdentityLinkPort | None = None,
    policy: SendPolicyProvider | None = None,
) -> tuple[InboundPipeline, ZaloBotApiAdapter]:
    locks = ConversationLocks()
    adapter = ZaloBotApiAdapter(config, policy=policy, locks=locks)
    verification: VerificationService | None = None
    if link is not None and config.phone_hash_pepper is not None:
        verification = VerificationService(
            PhoneHasher(config.phone_hash_pepper),
            link,
            max_attempts=config.verification_max_attempts,
            lockout=timedelta(minutes=config.verification_lockout_minutes),
        )
    pipeline = InboundPipeline(
        adapter,
        sink or LoggingSink(),
        allowlist=config.build_allowlist(),
        limiter=SlidingWindowRateLimiter(config.inbound_rate_limit_per_minute, 60.0),
        locks=locks,
        reachability=adapter.reachability,
        verification=verification,
        phone_extractor=extract_shared_phone,
        batch_window_seconds=config.batch_window_seconds,
        batch_max_wait_seconds=max(config.batch_max_wait_seconds, config.batch_window_seconds),
        batch_max_items=config.batch_max_items,
    )
    return pipeline, adapter


def install_zalo_webhooks(
    app: FastAPI,
    *,
    config: BotApiConfig | None = None,
    sink: InboundSink | None = None,
    link: IdentityLinkPort | None = None,
    policy: SendPolicyProvider | None = None,
) -> ZaloWebhookRouter:
    """Attach the webhook ingress (and the bot adapter as ``app.state.zalo_bot``) to ``app``.

    The Bot API channel is registered only when a token and a webhook secret are configured; without
    them every webhook answers ``channel_unavailable`` (fail closed).
    """
    settings = config or BotApiConfig()
    pipelines: dict[ChannelKind, InboundPipeline] = {}
    if settings.token is not None and settings.webhook_secret is not None:
        pipeline, adapter = build_bot_pipeline(settings, sink=sink, link=link, policy=policy)
        pipelines[ChannelKind.ZALO_BOT] = pipeline
        app.state.zalo_bot = adapter
    ingress = ZaloWebhookRouter(pipelines)
    app.state.webhook_ingress = ingress
    return ingress
