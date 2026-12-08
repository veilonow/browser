import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(),
  saveDialog: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: mocks.listen }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: mocks.saveDialog }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openPath: vi.fn(), openUrl: vi.fn() }));

const VALID_ACCOUNT = {
  signed_in: true, valid: true, email: "a@b.io", plan: "Pro", profiles: 50,
  until: 4_000_000_000, buy_url: "https://veilonow.io/browser.php#pricing", reason: null,
};

describe("AccountGate", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.listen.mockResolvedValue(vi.fn());
  });
  afterEach(cleanup);

  it("keeps the app hidden until sign-in succeeds, sending the typed credentials", async () => {
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "account_status") {
        return { ...VALID_ACCOUNT, signed_in: false, valid: false, email: null, reason: "Sign in" };
      }
      if (command === "account_login") return VALID_ACCOUNT;
      if (command === "runtime_status") return { supported: true, installed: true, update_available: false };
      if (["profile_list", "fingerprint_list", "process_list", "proxy_list"].includes(command)) return [];
      return null;
    });
    render(<App />);

    expect(await screen.findByText("Sign in to Veilo Browser")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Proxies" })).not.toBeInTheDocument();

    fireEvent.change(screen.getByPlaceholderText("Email"), { target: { value: "a@b.io" } });
    fireEvent.change(screen.getByPlaceholderText("Password"), { target: { value: "hunter22" } });
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));

    expect(await screen.findByRole("button", { name: "Proxies" })).toBeInTheDocument();
    expect(mocks.invoke).toHaveBeenCalledWith("account_login", { email: "a@b.io", password: "hunter22" });
  });
});

describe("ProxiesView", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.stubGlobal("localStorage", {
      getItem: vi.fn().mockReturnValue(null),
      setItem: vi.fn(),
      removeItem: vi.fn(),
      clear: vi.fn(),
      key: vi.fn().mockReturnValue(null),
      length: 0,
    });
    mocks.listen.mockResolvedValue(vi.fn());
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "runtime_status") {
        return { supported: true, installed: true, update_available: false };
      }
      if (command === "account_status") return VALID_ACCOUNT;
      if (command === "proxy_list") {
        return [{
          id: "proxy-1",
          name: "Fast proxy",
          kind: "http",
          host: "1.2.3.4",
          port: 8080,
          username: "",
          password: "",
          country: "US",
          notes: "",
        }];
      }
      if (["profile_list", "fingerprint_list", "process_list"].includes(command)) return [];
      if (command === "proxy_last_test") {
        return {
          first_seen: "@1",
          last_seen: "@2",
          ip: "1.2.3.4",
          country_code: "US",
          country: "United States",
          region: "",
          city: "",
          isp: "",
          timezone: "",
          latitude: 0,
          longitude: 0,
          tcp_ms: 87,
          udp_ms: null,
          udp_error: null,
          provider: "unit",
        };
      }
      return null;
    });
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("offers the shop when the account has no Veilo connection", async () => {
    const base = mocks.invoke.getMockImplementation()!;
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) =>
      command === "account_veilo_proxies"
        ? { added: 0, updated: 0, total: 0, active: false, buy_url: "https://veilonow.io/#pricing", manage_url: "" }
        : base(command, args));
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Proxies" }));
    fireEvent.click(await screen.findByRole("button", { name: "Veilo proxies" }));

    expect(await screen.findByText("No Veilo connection yet")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open veilonow.io" }));
    const { openUrl } = await import("@tauri-apps/plugin-opener");
    await vi.waitFor(() => expect(openUrl).toHaveBeenCalledWith("https://veilonow.io/#pricing"));
  });

  it("shows the latest TCP latency in its own column", async () => {
    render(<App />);

    fireEvent.click(await screen.findByRole("button", { name: "Proxies" }));

    expect(screen.getByText("Latency")).toBeInTheDocument();
    expect(await screen.findByText("87 ms")).toBeInTheDocument();
  });
});

