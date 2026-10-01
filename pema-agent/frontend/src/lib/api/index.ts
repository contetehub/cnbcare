import type { components, paths } from "./schema";

/** DTOs generated from the BE OpenAPI (`make types`). Never edit schema.d.ts by hand. */
export type Schemas = components["schemas"];
export type ApiPaths = paths;

export type Role = Schemas["Role"];
export type Permission = Schemas["Permission"];
export type ErrorCode = Schemas["ErrorCode"];
export type ErrorResponse = Schemas["ErrorResponse"];
export type ReviewItem = Schemas["ReviewItemOut"];
export type CrmTask = Schemas["CrmTaskOut"];
export type ChannelSettings = Schemas["ChannelSettingsOut"];
export type UserSummary = Schemas["UserSummary"];
export type Conversation = Schemas["ConversationOut"];
export type ConversationSummary = Schemas["ConversationSummary"];
export type Message = Schemas["MessageOut"];
export type Patient = Schemas["PatientOut"];
export type Patient360 = Schemas["Patient360"];
export type CrmRule = Schemas["CrmRuleOut"];
export type KbDocument = Schemas["KbDocumentOut"];
export type KbSearchHit = Schemas["KbSearchHit"];
export type AgentRun = Schemas["AgentRunOut"];
export type AuditLog = Schemas["AuditLogOut"];
export type SourceCitation = Schemas["SourceCitation"];

export type TaskStatus = Schemas["TaskStatus"];
export type RuleKey = Schemas["RuleKey"];
export type CrmChannel = Schemas["CrmChannel"];
export type CrmOutcome = Schemas["CrmOutcome"];
export type TaskPriority = Schemas["TaskPriority"];
export type ChannelKind = Schemas["ChannelKind"];
export type ConversationStatus = Schemas["ConversationStatus"];
export type ReviewStatus = Schemas["ReviewStatus"];
export type ReviewKind = Schemas["ReviewKind"];
export type RiskLevel = Schemas["RiskLevel"];
export type AiFlow = Schemas["AiFlow"];
export type RuleSendMode = Schemas["RuleSendMode"];
export type BridgeState = Schemas["BridgeState"];

export interface Page<T> {
  items: T[];
  total: number;
  limit: number;
  offset: number;
}
