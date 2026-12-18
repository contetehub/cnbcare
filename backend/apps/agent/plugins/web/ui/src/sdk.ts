/**
 * Shared browser plugin SDK type contract (`window.__CONTETE_AGENT__`).
 * The host dashboard (`frontend/`) provides the runtime implementation before loading each
 * plugin's IIFE bundle; bundled plugins import `type { Sdk }` from here at build time.
 */
import type * as React from "react";
import type {
  ButtonHTMLAttributes,
  ComponentType,
  InputHTMLAttributes,
  ReactElement,
  ReactNode,
  SelectHTMLAttributes,
} from "react";
import type * as jsxRuntime from "react/jsx-runtime";

export type Method = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

export interface Api {
  request<T>(method: Method, path: string, body?: unknown): Promise<T>;
  get<T>(path: string): Promise<T>;
  post<T>(path: string, body?: unknown): Promise<T>;
  put<T>(path: string, body?: unknown): Promise<T>;
  patch<T>(path: string, body?: unknown): Promise<T>;
  del<T>(path: string): Promise<T>;
}

export type KitTone = "neutral" | "info" | "success" | "warning" | "danger";

export interface Kit {
  Button: (
    props: ButtonHTMLAttributes<HTMLButtonElement> & {
      variant?: "primary" | "secondary" | "danger" | "ghost";
      busy?: boolean;
    },
  ) => ReactElement;
  Card: (props: { title?: ReactNode; aside?: ReactNode; children: ReactNode }) => ReactElement;
  PageHeader: (props: { title: string; subtitle?: string; aside?: ReactNode }) => ReactElement;
  Field: (props: { label: string; hint?: ReactNode; error?: string; children: ReactNode }) => ReactElement;
  Input: (props: InputHTMLAttributes<HTMLInputElement>) => ReactElement;
  Select: (
    props: SelectHTMLAttributes<HTMLSelectElement> & {
      options: readonly { value: string; label: string }[];
    },
  ) => ReactElement;
  Toggle: (props: {
    checked: boolean;
    onChange: (next: boolean) => void;
    label: string;
    disabled?: boolean;
  }) => ReactElement;
  Badge: (props: { tone?: KitTone; children: ReactNode }) => ReactElement;
  Notice: (props: { tone?: KitTone; children: ReactNode }) => ReactElement;
  Empty: (props: { children: ReactNode }) => ReactElement;
  FIELD_CLASS: string;
}

export interface PluginPage {
  id: string;
  title: string;
  component: ComponentType;
}

export interface Contribution {
  pages?: PluginPage[];
  section?: { title: string; page: string };
  personNames?: (channel: string, userIds: readonly string[]) => Promise<Record<string, string>>;
}

export interface Sdk {
  version: 1;
  React: typeof React;
  jsxRuntime: typeof jsxRuntime;
  api: Api;
  agentApi?: Api;
  ui: Kit;
  register(plugin: string, contribution: Contribution): void;
}

declare global {
  interface Window {
    __CONTETE_AGENT__?: Sdk;
  }
}
