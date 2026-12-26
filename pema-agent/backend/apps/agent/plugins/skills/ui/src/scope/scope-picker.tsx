/** Where an item applies: chips for the scopes it has, and a way to add agent, plugin, channel, group_role or peer. */
import { useState } from "react";

import { AGENT_SCOPE, ROLE_OPTIONS, scopeLabel, scopeOf, validScope } from "../logic";
import { Chip } from "../parts";
import { ui } from "../sdk";
import type { Choices } from "../types";

const KIND_OPTIONS = [
  { value: "channel", label: "Một kênh (một tài khoản)" },
  { value: "plugin", label: "Mọi kênh của một plugin" },
  { value: "group_role", label: "Nhóm quan hệ" },
  { value: "peer", label: "Đúng 1 người / hội thoại" },
  { value: AGENT_SCOPE, label: "Cả agent" },
] as const;

type AddKind = (typeof KIND_OPTIONS)[number]["value"];
type KeyedKind = Exclude<AddKind, typeof AGENT_SCOPE>;

const KEY_LABEL: Record<KeyedKind, string> = {
  channel: "Tên kênh",
  plugin: "Tên plugin",
  group_role: "Mã nhóm quan hệ",
  peer: "Mã người / hội thoại (peer ID)",
};

const KEY_PLACEHOLDER: Record<KeyedKind, string> = {
  channel: "ví dụ zalo-123",
  plugin: "ví dụ zalo",
  group_role: "ví dụ customer, staff, family",
  peer: "ví dụ zalo:123456 hoặc user_id",
};

function isAddKind(value: string): value is AddKind {
  return KIND_OPTIONS.some((option) => option.value === value);
}

function addedScope(kind: AddKind, key: string): string {
  if (kind === AGENT_SCOPE) return AGENT_SCOPE;
  return scopeOf(kind, key);
}

function suggestionsOf(kind: KeyedKind, choices: Choices): readonly { value: string; label?: string }[] {
  if (kind === "plugin") return choices.plugins.map((name) => ({ value: name }));
  if (kind === "channel") return choices.channels.map((name) => ({ value: name }));
  if (kind === "group_role") return ROLE_OPTIONS;
  return [];
}

export function ScopePicker({
  scopes,
  choices,
  onChange,
}: {
  scopes: readonly string[];
  choices: Choices;
  onChange: (next: string[]) => void;
}) {
  const [kind, setKind] = useState<AddKind>("channel");
  const [key, setKey] = useState("");
  const candidate = addedScope(kind, key);
  const addable = validScope(candidate) && !scopes.includes(candidate);
  const options = kind === AGENT_SCOPE ? [] : suggestionsOf(kind, choices);

  function add() {
    if (!addable) return;
    onChange([...scopes, candidate]);
    setKey("");
  }

  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center gap-1.5">
        {scopes.length === 0 && (
          <span className="text-small text-ink-soft">Chưa chọn nơi nào, nên áp dụng cho cả agent.</span>
        )}
        {scopes.map((scope) => (
          <Chip key={scope} onRemove={() => onChange(scopes.filter((other) => other !== scope))}>
            {scopeLabel(scope)}
          </Chip>
        ))}
      </div>
      <div className="flex flex-wrap items-end gap-2">
        <div className="min-w-48 flex-1">
          <ui.Select
            aria-label="Loại nơi áp dụng"
            value={kind}
            options={KIND_OPTIONS}
            onChange={(event) => {
              if (isAddKind(event.target.value)) {
                setKind(event.target.value);
                setKey("");
              }
            }}
          />
        </div>
        {kind !== AGENT_SCOPE && (
          <div className="min-w-48 flex-1">
            <ui.Input
              aria-label={KEY_LABEL[kind]}
              list={options.length > 0 ? "skills-scope-options" : undefined}
              placeholder={KEY_PLACEHOLDER[kind]}
              value={key}
              onChange={(event) => setKey(event.target.value)}
            />
            <datalist id="skills-scope-options">
              {options.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </datalist>
          </div>
        )}
        <ui.Button variant="secondary" disabled={!addable} onClick={add}>
          Thêm nơi áp dụng
        </ui.Button>
      </div>
    </div>
  );
}
