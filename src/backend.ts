import { Channel, invoke } from "@tauri-apps/api/core";

export type Settings = {
  name: string;
  color: string;
  screenshots: string;
  note: string;
  proxy: string;
  language: string;
  timezone: string;
};
export type Browser = Settings & {
  id: string;
  status: "stopped" | "starting" | "running" | "stopping";
  endpoint: string | null;
  page?: { title: string; url: string } | null;
};
export type State = { browsers: Browser[]; signedIn: boolean; download: number | null };

export const getState = () => invoke<State>("get_state");
export const saveBrowser = (id: string | null, settings: Settings) => invoke<void>("save_browser", { id, settings });
export const deleteBrowser = (id: string) => invoke<void>("delete_browser", { id });
export const startBrowser = (id: string) => invoke<void>("start_browser", { id });
export const stopBrowser = (id: string) => invoke<void>("stop_browser", { id });
export const showBrowser = (id: string) => invoke<void>("show_browser", { id });
export type AiApp = {
  id: "claude-code" | "claude-desktop" | "codex" | "cursor" | "workbuddy" | "deepseek-harness";
  name: string;
  entry: string | null;
  stale: boolean;
  problem: string | null;
};
export const listApps = (id: string) => invoke<AiApp[]>("list_apps", { id });
export const connectApp = (id: string, client: AiApp["id"]) => invoke<void>("connect_app", { id, client });
export const disconnectApp = (id: string, client: AiApp["id"]) => invoke<void>("disconnect_app", { id, client });
export type Question = { id: string; browser: string; name: string; color: string; reason: string };
export const getQuestion = () => invoke<Question | null>("get_question");
export const answerQuestion = (id: string, done: boolean) => invoke<void>("answer_question", { id, done });
export type Step = { time: number; tool: string; address: string };
export type Entry = { name: string; started: number; finished: boolean; steps: Step[] };
export const listRecords = (id: string) => invoke<Entry[]>("list_records", { id });
export const recordPicture = (id: string, name: string) => invoke<string | null>("record_picture", { id, name });
export const deleteRecords = (id: string, name: string | null) => invoke<void>("delete_records", { id, name });
export const cancelSignIn = () => invoke<void>("cancel_sign_in");
export const openSignInPage = () => invoke<void>("open_sign_in_page");
export const signOut = () => invoke<void>("sign_out");

/** Resolves when the user has approved, or when the sign-in was cancelled here. */
export function signIn(showCode: (code: string) => void) {
  const onCode = new Channel<string>();
  onCode.onmessage = showCode;
  return invoke<void>("sign_in", { onCode });
}
