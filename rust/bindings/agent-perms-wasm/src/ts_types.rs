//! Ambient TypeScript definitions emitted verbatim into generated `.d.ts` files.

use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const AGENT_PERMS_TS_DEFS: &str = r#"
export type PermissionDecision = "deny" | "ask" | "allow";

export type RuleTier = "deny" | "ask" | "allow";

export type AgentId = "claude-code" | "opencode" | "crush" | "kiro" | "codex" | "omp";

export type Format = "canonical" | AgentId;

export interface ValidationError {
  path: string;
  message: string;
}

export interface ValidateResult {
  valid: boolean;
  errors: ValidationError[];
}

export interface SafeParseResult {
  success: boolean;
  data?: Record<string, unknown>;
  error?: ValidationError[];
}

export interface EvaluationContext {
  cwd?: string;
  branch?: string;
  repo?: string;
  remote?: string;
  env?: Record<string, string>;
  now?: string;
  actors?: string[];
  roles?: string[];
  depth?: number;
  [key: string]: unknown;
}

export interface DecisionStep {
  command: string;
  decision: PermissionDecision;
  reason: string;
  rule?: Record<string, unknown>;
  source?: string;
  hidden?: boolean;
  approvers?: Record<string, unknown>;
}

export interface Explanation {
  decision: PermissionDecision;
  steps: DecisionStep[];
  hidden: boolean;
}

export interface CheckResult {
  decision: PermissionDecision;
  steps: DecisionStep[];
  hidden: boolean;
}

export interface CompanionFile {
  path: string;
  content: string;
}

export interface ConvertResult {
  output: unknown;
  from: Format;
  ruleCount: number;
  companionFiles?: CompanionFile[];
}

export interface ReplayCounts {
  allow: number;
  ask: number;
  deny: number;
}

export interface ToolCall {
  tool: string;
  subject?: string;
  context?: EvaluationContext;
  outcome?: "ran" | "denied" | "rejected";
}

export interface ReplayedCall {
  call: ToolCall;
  decision: PermissionDecision;
  steps: DecisionStep[];
}

export interface ReplayReport {
  counts: ReplayCounts;
  differing: ReplayedCall[];
}

export interface Suggestion {
  rule: Record<string, unknown>;
  count: number;
}

export interface ConfineOptions {
  roots: string[];
  cwd: string;
  outside?: "ask" | "deny";
}

export interface CodexEncoding {
  config: Record<string, unknown>;
  execpolicy?: string;
}
"#;
