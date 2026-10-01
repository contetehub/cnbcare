"""Agents: persona, per-agent model, tools, context window (package D2 implements the store;
D1 owns the meaning of the fields). Port of src/server/routes/agent-routes.ts."""

from __future__ import annotations

from fastapi import status

from pema.api.deps import admin_router, not_implemented
from pema_contracts.admin_agent import AgentCreate, AgentOut, AgentUpdate

router = admin_router("agents", "admin-agents")


@router.get("", response_model=list[AgentOut], summary="Agents with the number of accounts using each")
async def list_agents() -> list[AgentOut]:
    not_implemented()


@router.post("", response_model=AgentOut, status_code=status.HTTP_201_CREATED, summary="Create an agent")
async def create_agent(body: AgentCreate) -> AgentOut:
    not_implemented()


@router.patch(
    "/{agent_id}", response_model=AgentOut, summary="Update persona, model override, tools, profile"
)
async def update_agent(agent_id: str, body: AgentUpdate) -> AgentOut:
    not_implemented()


@router.delete(
    "/{agent_id}",
    status_code=status.HTTP_204_NO_CONTENT,
    summary="Delete an agent (refused while an account uses it; clears its KB and MCP bindings)",
)
async def delete_agent(agent_id: str) -> None:
    not_implemented()
