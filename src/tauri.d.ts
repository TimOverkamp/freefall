// Minimal surface of the Tauri v2 global API (withGlobalTauri) used by the frontend,
// plus the `ff` event / action contract from src-tauri/src/events.rs and control/tools.rs.

type AgentState = 'idle' | 'listening' | 'thinking' | 'acting' | 'paused' | 'confirm';
type Rect = { x: number; y: number; w: number; h: number };

type Action =
  | { tool: 'annotate'; shape: 'ring' | 'box' | 'arrow' | 'crosshair'; bounds: Rect; label: string }
  | { tool: 'click'; x: number; y: number; button: 'left' | 'right' | 'middle'; count: number }
  | { tool: 'type_text'; text: string }
  | { tool: 'scroll'; x: number; y: number; dx: number; dy: number }
  | { tool: 'hotkey'; keys: string[] }
  | { tool: 'wait'; ms: number }
  | { tool: 'ask_confirm'; reason: string; pending_action: Action }
  | { tool: 'done'; summary: string };

type Settings = {
  stt: 'sherpa_onnx' | 'openai_ws' | 'direct_audio';
  profile: string;
  profiles: string[];
  dry_run: boolean;
  guide_only: boolean;
  listening: boolean;
};

type FFEvent =
  | { type: 'state'; state: AgentState }
  | { type: 'mic_level'; rms: number }
  | { type: 'vad'; speaking: boolean }
  | { type: 'transcript'; text: string; is_final: boolean; language: string | null; latency_ms: number | null }
  | {
      type: 'frame';
      width: number;
      height: number;
      screen: [number, number, number, number];
      diff: number;
      sent: boolean;
      sent_count: number;
      skipped_count: number;
      jpeg: string | null;
    }
  | { type: 'uia'; tree: string }
  | { type: 'reasoning'; delta: string }
  | { type: 'agent_text'; delta: string }
  | { type: 'raw_output'; text: string }
  | { type: 'action'; action: Action; executed: boolean; note: string }
  | { type: 'confirm'; reason: string; action: Action }
  | { type: 'tool_result'; ok: boolean; message: string }
  | { type: 'timing'; step: number; stages: [string, number][] }
  | ({ type: 'settings' } & Settings)
  | { type: 'error'; message: string };

interface TauriWindow {
  outerPosition(): Promise<{ x: number; y: number }>;
  outerSize(): Promise<{ width: number; height: number }>;
  scaleFactor(): Promise<number>;
  setPosition(p: object): Promise<void>;
  setSize(s: object): Promise<void>;
}

interface Window {
  __TAURI__: {
    core: { invoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> };
    event: { listen<T>(name: string, cb: (e: { payload: T }) => void): Promise<() => void> };
    window: {
      getCurrentWindow(): TauriWindow;
      Window: { getByLabel(label: string): Promise<TauriWindow | null> };
      PhysicalPosition: new (x: number, y: number) => object;
      PhysicalSize: new (width: number, height: number) => object;
    };
  };
}
