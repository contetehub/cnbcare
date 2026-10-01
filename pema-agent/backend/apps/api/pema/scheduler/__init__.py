"""Scheduler: parser, next-run, loop, atomic proactive caps, delivery attempts, recovery. Owner: S.
Ported from src/scheduler. Never imports pema.agent: the agent engine is injected (AgentEngine).
"""
