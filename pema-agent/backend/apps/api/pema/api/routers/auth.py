"""Identity and RBAC (package B1 implements). Session = HttpOnly JWT cookie."""

from __future__ import annotations

from fastapi import APIRouter, Security, status

from pema.api.deps import ERROR_RESPONSES, cookie_scheme, not_implemented
from pema_contracts.auth import LoginRequest, MeResponse, PermissionsResponse, SessionInfo

router = APIRouter(tags=["auth"], responses=ERROR_RESPONSES)


@router.post("/auth/login", response_model=SessionInfo, summary="Sign in and set the session cookie")
async def login(body: LoginRequest) -> SessionInfo:
    not_implemented()


@router.post(
    "/auth/refresh",
    response_model=SessionInfo,
    dependencies=[Security(cookie_scheme)],
    summary="Extend the current session",
)
async def refresh() -> SessionInfo:
    not_implemented()


@router.post(
    "/auth/logout",
    status_code=status.HTTP_204_NO_CONTENT,
    dependencies=[Security(cookie_scheme)],
    summary="Clear the session cookie",
)
async def logout() -> None:
    not_implemented()


@router.get(
    "/me",
    response_model=MeResponse,
    dependencies=[Security(cookie_scheme)],
    summary="Current user, clinic and permission list",
)
async def me() -> MeResponse:
    not_implemented()


@router.get(
    "/permissions",
    response_model=PermissionsResponse,
    dependencies=[Security(cookie_scheme)],
    summary="Permission codes of the current role (deny by default)",
)
async def permissions() -> PermissionsResponse:
    not_implemented()
