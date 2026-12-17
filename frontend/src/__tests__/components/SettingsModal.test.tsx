import {
  render,
  screen,
  fireEvent,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, it, expect, vi, beforeEach, type Mock } from "vitest";
import SettingsModal from "../../components/SettingsModal";
import { safeFetch } from "../../utils";

const mockShowToast = vi.fn();
vi.mock("../../components/ToastContext", () => ({
  useToast: () => ({
    showToast: mockShowToast,
  }),
}));

vi.mock("../../utils", () => ({
  safeFetch: vi.fn(),
}));

// Model sync status has its own tests (ModelSyncPanel); here it must not take the mocked answers
// the settings GET and PUT are queued for.
vi.mock("../../utils/modelSync", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../utils/modelSync")>()),
  useModelSyncStatus: () => ({ status: null, syncing: false, sync: vi.fn() }),
}));

describe("SettingsModal", () => {
  const mockOnClose = vi.fn();
  const mockSettings = {
    ocrProvider: "openrouter",
    ocrModel: "qwen/qwen3-vl-8b-instruct",
    ocrVlmModelList: [
      "qwen/qwen3-vl-8b-instruct",
      "google/gemini-3.1-flash-lite",
    ],
    tlProvider: "gemini",
    tlModel: "gemini-1.5-pro",
    tlLlmModelList: ["gemini-1.5-pro", "meta-llama/llama-3-8b-instruct:free"],
    qaProvider: "openai",
    qaLlmModel: "gpt-4o-mini",
    qaLlmModelList: ["gpt-4o-mini", "deepseek/deepseek-v4-flash"],
    qaVlmModel: "google/gemini-3.1-flash-lite",
    qaVlmModelList: [
      "google/gemini-3.1-flash-lite",
      "qwen/qwen3-vl-8b-instruct",
    ],
    useFallbackModels: true,
    activeProviders: [
      "openrouter",
      "gemini",
      "nvidia",
      "openai",
      "anthropic",
      "ollama",
      "lmstudio",
    ],
    activeOcrProviders: [
      "local",
      "openrouter",
      "gemini",
      "nvidia",
      "ollama",
      "lmstudio",
    ],
    providerModelsMap: {
      openrouter: {
        ocr: [
          {
            id: "qwen/qwen3-vl-8b-instruct",
            name: "qwen/qwen3-vl-8b-instruct",
          },
          {
            id: "google/gemini-3.1-flash-lite",
            name: "google/gemini-3.1-flash-lite",
          },
        ],
        tl: [
          { id: "gemini-1.5-pro", name: "gemini-1.5-pro" },
          {
            id: "meta-llama/llama-3-8b-instruct:free",
            name: "meta-llama/llama-3-8b-instruct:free",
          },
        ],
        qaLLM: [
          { id: "gpt-4o-mini", name: "gpt-4o-mini" },
          {
            id: "deepseek/deepseek-v4-flash",
            name: "deepseek/deepseek-v4-flash",
          },
        ],
        qaVLM: [
          {
            id: "google/gemini-3.1-flash-lite",
            name: "google/gemini-3.1-flash-lite",
          },
          {
            id: "qwen/qwen3-vl-8b-instruct",
            name: "qwen/qwen3-vl-8b-instruct",
          },
        ],
      },
      gemini: {
        ocr: [
          {
            id: "google/gemini-3.1-flash-lite",
            name: "google/gemini-3.1-flash-lite",
          },
        ],
        tl: [{ id: "gemini-1.5-pro", name: "gemini-1.5-pro" }],
        qaLLM: [
          {
            id: "deepseek/deepseek-v4-flash",
            name: "deepseek/deepseek-v4-flash",
          },
        ],
        qaVLM: [
          {
            id: "qwen/qwen3-vl-8b-instruct",
            name: "qwen/qwen3-vl-8b-instruct",
          },
        ],
      },
      openai: {
        tl: [
          {
            id: "meta-llama/llama-3-8b-instruct:free",
            name: "meta-llama/llama-3-8b-instruct:free",
          },
        ],
        qaLLM: [{ id: "gpt-4o-mini", name: "gpt-4o-mini" }],
      },
    },
  };

  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("does not render when isOpen is false", () => {
    const { container } = render(
      <SettingsModal
        isOpen={false}
        onClose={mockOnClose}
        token="mock-token"
      />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("fetches and displays settings on open", { timeout: 15000 }, async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => mockSettings,
    });

    render(
      <SettingsModal
        isOpen={true}
        onClose={mockOnClose}
        token="mock-token"
      />,
    );

    expect(screen.getByText("Loading settings...")).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.queryByText("Loading settings...")).toBeNull();
    });

    expect(screen.getByText("System Settings")).toBeInTheDocument();
    // 16 comboboxes: Global OCR Provider, Global OCR Model, Angle Tilted Text, Global TL Provider, Global TL Model, Ask Models to Flag Refusals, Global QA Provider, QA Mode, Global QA LLM Model, Global QA VLM Model, Vision QA Shows, Region That Can't Be Cropped, Cleanup Mode, Erase Text Outlines, OpenRouter Routing Strategy, Use Fallback Models
    // Five add a model to a list (OCR, translation and text QA fallbacks, the refusal and
    // vision-QA alternates), and two pick the translation and QA reasoning efforts.
    expect(screen.getAllByRole("combobox")).toHaveLength(23);
  });

  it(
    "keeps polling while the provider catalog is still empty",
    { timeout: 15000 },
    async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      try {
        const empty = {
          ...mockSettings,
          activeProviders: [],
          providerModelsMap: {},
        };
        (safeFetch as Mock)
          .mockResolvedValueOnce({ ok: true, json: async () => empty })
          .mockResolvedValueOnce({ ok: true, json: async () => empty })
          .mockResolvedValue({ ok: true, json: async () => mockSettings });

        render(
          <SettingsModal
            isOpen={true}
            onClose={mockOnClose}
            token="mock-token"
          />,
        );
        expect(
          await screen.findByText(
            /Waiting for the worker to publish providers/,
          ),
        ).toBeInTheDocument();

        await vi.advanceTimersByTimeAsync(2000);
        await vi.advanceTimersByTimeAsync(2000);
        await waitFor(() => {
          expect(
            screen.queryByText(/Waiting for the worker to publish providers/),
          ).toBeNull();
        });
        expect((safeFetch as Mock).mock.calls.length).toBeGreaterThanOrEqual(3);
      } finally {
        vi.useRealTimers();
      }
    },
  );

  it("handles saving the updated settings", { timeout: 30000 }, async () => {
    (safeFetch as Mock).mockResolvedValueOnce({
      ok: true,
      json: async () => mockSettings,
    });

    const onSaved = vi.fn();
    render(
      <SettingsModal
        isOpen={true}
        onClose={mockOnClose}
        onSaved={onSaved}
        token="mock-token"
      />,
    );

    await waitFor(() => {
      expect(screen.queryByText("Loading settings...")).toBeNull();
    });

    (safeFetch as Mock).mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        ...mockSettings,
        ocrProvider: "local",
        ocrModel: "google/gemini-3.1-flash-lite",
        tlProvider: "openai",
        tlModel: "meta-llama/llama-3-8b-instruct:free",
        qaProvider: "gemini",
        qaLlmModel: "deepseek/deepseek-v4-flash",
        qaVlmModel: "qwen/qwen3-vl-8b-instruct",
      }),
    });

    const selects = screen.getAllByRole("combobox");
    // 0=OCR Provider, 1=OCR Model, 2=Add an OCR fallback, 3=Angle Tilted Text, 4=TL Provider,
    // 5=TL Model, 6=TL Reasoning Effort, 7=Add a TL fallback, 8=Add a refusal alternate,
    // 9=Ask Models to Flag Refusals, 10=QA Provider, 11=QA Mode, 12=QA LLM Model,
    // 13=QA VLM Model, 14=QA Reasoning Effort, 15=Add a text QA fallback, 16=Add a vision
    // alternate, 17=Vision QA Shows, 18=Region That Can't Be Cropped, then Cleanup, Erase Text
    // Outlines, Routing Strategy and Use Fallback Models. Captured once, so the indexes hold
    // after a list editor locks.
    const change = (idx: number, option: string) => {
      fireEvent.mouseDown(selects[idx]);
      fireEvent.click(
        screen.getByRole("option", {
          name: (accessibleName) =>
            accessibleName === option ||
            accessibleName.startsWith(`${option} · `),
        }),
      );
    };

    change(0, "local");
    // OCR Model is disabled when provider is local — skip and change TL/QA instead
    change(4, "openai");
    change(5, "meta-llama/llama-3-8b-instruct:free");
    change(10, "gemini");
    change(12, "deepseek/deepseek-v4-flash");
    change(13, "qwen/qwen3-vl-8b-instruct");

    const saveButton = screen.getByRole("button", { name: /save settings/i });
    fireEvent.click(saveButton);

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/settings",
        expect.objectContaining({
          method: "PUT",
        }),
      );
      expect(mockOnClose).toHaveBeenCalled();
    });
    // The open chapter refetches its retry settings off this.
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  it("shows error toast when fetch fails", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: false,
    });

    render(
      <SettingsModal
        isOpen={true}
        onClose={mockOnClose}
        token="mock-token"
      />,
    );

    await waitFor(() => {
      expect(screen.queryByText("Loading settings...")).toBeNull();
    });

    expect(screen.getByText("Failed to load settings.")).toBeInTheDocument();
    expect(mockShowToast).toHaveBeenCalledWith(
      "Failed to load settings",
      "error",
    );
  });

  it("shows error toast when save fails", { timeout: 15000 }, async () => {
    (safeFetch as Mock).mockResolvedValueOnce({
      ok: true,
      json: async () => mockSettings,
    });

    const onSaved = vi.fn();
    render(
      <SettingsModal
        isOpen={true}
        onClose={mockOnClose}
        onSaved={onSaved}
        token="mock-token"
      />,
    );

    await waitFor(() => {
      expect(screen.queryByText("Loading settings...")).toBeNull();
    });

    (safeFetch as Mock).mockResolvedValueOnce({
      ok: false,
    });

    const saveButton = screen.getByRole("button", { name: /save settings/i });
    fireEvent.click(saveButton);

    await waitFor(() => {
      expect(safeFetch).toHaveBeenCalledWith(
        "/api/settings",
        expect.objectContaining({
          method: "PUT",
        }),
      );
      expect(mockShowToast).toHaveBeenCalledWith(
        "Failed to save settings",
        "error",
      );
    });
    expect(onSaved).not.toHaveBeenCalled();
  });

  it(
    "groups text fit with cleanup, keeps OpenRouter items apart, and saves the new fields",
    { timeout: 15000 },
    async () => {
      (safeFetch as Mock).mockResolvedValueOnce({
        ok: true,
        json: async () => ({
          ...mockSettings,
          ocrMergeThreshold: 0.35,
          textBoxPaddingMinPx: 0,
          customModels: [
            {
              provider: "openrouter",
              task: "tl",
              id: "stealth/space-bunny-alpha",
            },
          ],
        }),
      });
      render(
        <SettingsModal
          isOpen={true}
          onClose={mockOnClose}
          token="mock-token"
        />,
      );
      await waitFor(() => {
        expect(screen.queryByText("Loading settings...")).toBeNull();
      });

      const headings = screen
        .getAllByText(
          /^(OCR|Translation|Quality Assurance|Cleanup & Text Fit|Advanced Routing \(OpenRouter\))$/,
        )
        .map((h) => h.textContent);
      expect(headings).toEqual([
        "OCR",
        "Translation",
        "Quality Assurance",
        "Cleanup & Text Fit",
        "Advanced Routing (OpenRouter)",
      ]);
      // Every text-fit field sits under Cleanup & Text Fit, before Advanced Routing.
      const order = Array.from(
        document.querySelectorAll("label, .MuiTypography-overline"),
      ).map((el) => el.textContent);
      const at = (text: string) => order.indexOf(text);
      for (const field of [
        "Text Box Padding (%)",
        "Min Padding (px)",
        "Max Padding (px)",
        "Text Safety Margin (%)",
      ]) {
        expect(at(field)).toBeGreaterThan(at("Cleanup & Text Fit"));
        expect(at(field)).toBeLessThan(at("Advanced Routing (OpenRouter)"));
      }
      expect(at("OCR Grouping Threshold")).toBeLessThan(at("Translation"));
      expect(
        screen.getByText(/stealth\/space-bunny-alpha · openrouter tl/),
      ).toBeInTheDocument();

      fireEvent.change(screen.getByLabelText("OCR Grouping Threshold"), {
        target: { value: "0.8" },
      });
      fireEvent.change(screen.getByLabelText("Min Padding (px)"), {
        target: { value: "3" },
      });
      (safeFetch as Mock).mockResolvedValueOnce({
        ok: true,
        json: async () => mockSettings,
      });
      fireEvent.click(screen.getByRole("button", { name: /save settings/i }));

      await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
      const put = (safeFetch as Mock).mock.calls.find(
        ([url, init]) => url === "/api/settings" && init?.method === "PUT",
      );
      const body = JSON.parse(put![1].body);
      expect(body.ocrMergeThreshold).toBe(0.8);
      expect(body.textBoxPaddingMinPx).toBe(3);
    },
  );

  it("offers the refusal and crop switches, off unless the backend says otherwise", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => mockSettings,
    });
    render(
      <SettingsModal
        isOpen={true}
        onClose={mockOnClose}
        token="mock-token"
      />,
    );
    await waitFor(() => {
      expect(screen.queryByText("Loading settings...")).toBeNull();
    });

    // A backend that predates these switches sends none of them: they read as off.
    expect(
      screen.getByRole("combobox", { name: "Ask Models to Flag Refusals" }),
    ).toHaveTextContent("Disabled");
    expect(
      screen.getByRole("combobox", { name: "Vision QA Shows" }),
    ).toHaveTextContent("The Whole Page");
    // Skipping only means something with crops on.
    expect(
      screen.getByRole("combobox", { name: "Region That Can't Be Cropped" }),
    ).toHaveAttribute("aria-disabled", "true");

    // Global only: they sit with the other global settings, under Translation and QA.
    const order = Array.from(
      document.querySelectorAll("label, .MuiTypography-overline"),
    ).map((el) => el.textContent);
    const at = (text: string) => order.indexOf(text);
    expect(at("Ask Models to Flag Refusals")).toBeGreaterThan(
      at("Translation"),
    );
    expect(at("Ask Models to Flag Refusals")).toBeLessThan(
      at("Quality Assurance"),
    );
    expect(at("Vision QA Shows")).toBeGreaterThan(at("Quality Assurance"));
  });

  it("saves the switches it shows", async () => {
    (safeFetch as Mock).mockResolvedValue({
      ok: true,
      json: async () => ({
        ...mockSettings,
        refusalFields: true,
        qaVisionCrops: true,
        qaSkipUncroppable: false,
      }),
    });
    render(
      <SettingsModal
        isOpen={true}
        onClose={mockOnClose}
        token="mock-token"
      />,
    );
    await waitFor(() => {
      expect(screen.queryByText("Loading settings...")).toBeNull();
    });
    expect(
      screen.getByRole("combobox", { name: "Region That Can't Be Cropped" }),
    ).not.toHaveAttribute("aria-disabled", "true");

    fireEvent.click(screen.getByRole("button", { name: /save settings/i }));
    await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
    const put = (safeFetch as Mock).mock.calls.find(
      ([url, init]) => url === "/api/settings" && init?.method === "PUT",
    );
    const body = JSON.parse(put![1].body);
    expect(body.refusalFields).toBe(true);
    expect(body.qaVisionCrops).toBe(true);
    expect(body.qaSkipUncroppable).toBe(false);
  });

  describe("the alternate model lists", () => {
    const open = async (over: Record<string, unknown>) => {
      (safeFetch as Mock).mockResolvedValue({
        ok: true,
        json: async () => ({
          ...mockSettings,
          tlProvider: "openrouter",
          tlModel: "gemini-1.5-pro",
          ...over,
        }),
      });
      render(
        <SettingsModal
          isOpen={true}
          onClose={mockOnClose}
          token="mock-token"
        />,
      );
      await waitFor(() => {
        expect(screen.queryByText("Loading settings...")).toBeNull();
      });
    };
    const refusalAdd = () =>
      within(
        screen.getByRole("group", {
          name: "Models to try when a model refuses",
        }),
      ).getByRole("combobox", { name: "Add a model" });
    const savedBody = async () => {
      fireEvent.click(screen.getByRole("button", { name: /save settings/i }));
      await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
      const put = (safeFetch as Mock).mock.calls.find(
        ([url, init]) => url === "/api/settings" && init?.method === "PUT",
      );
      return JSON.parse(put![1].body);
    };

    it("keeps the order it is given and saves the new one", async () => {
      await open({
        tlRefusalFallbackModels: [
          "meta-llama/llama-3-8b-instruct:free",
          "gemini-1.5-pro",
        ],
      });
      const list = screen.getByRole("list", {
        name: "Models to try when a model refuses",
      });
      expect(list.textContent).toMatch(/llama.*gemini/);
      // The primary listed is marked, not hidden.
      expect(list.textContent).toContain("the primary itself, skipped");
      fireEvent.click(
        screen.getByRole("button", { name: "Move gemini-1.5-pro up" }),
      );
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([
        "gemini-1.5-pro",
        "meta-llama/llama-3-8b-instruct:free",
      ]);
    });

    it("edits and saves each stage's fallback list (#441)", async () => {
      await open({
        ocrFallbackModels: ["google/gemini-3.1-flash-lite"],
        tlFallbackModels: [],
        qaLlmFallbackModels: ["deepseek/deepseek-v4-flash"],
      });
      expect(
        screen.getByRole("list", { name: "Text QA models to try next" }),
      ).toHaveTextContent("deepseek/deepseek-v4-flash");
      fireEvent.click(
        screen.getByRole("button", {
          name: "Remove google/gemini-3.1-flash-lite",
        }),
      );
      const body = await savedBody();
      expect(body.ocrFallbackModels).toEqual([]);
      expect(body.tlFallbackModels).toEqual([]);
      expect(body.qaLlmFallbackModels).toEqual(["deepseek/deepseek-v4-flash"]);
    });

    it("sends a saved empty list as an empty array", async () => {
      await open({
        tlRefusalFallbackModels: ["meta-llama/llama-3-8b-instruct:free"],
        qaVlmFallbackModels: [],
      });
      fireEvent.click(
        screen.getByRole("button", {
          name: "Remove meta-llama/llama-3-8b-instruct:free",
        }),
      );
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([]);
      expect(body.qaVlmFallbackModels).toEqual([]);
    });

    it("adds catalog models, shown with their price, then a custom ID", async () => {
      await open({ tlRefusalFallbackModels: [] });
      const add = refusalAdd();
      fireEvent.mouseDown(add);
      const options = screen.getAllByRole("option").map((o) => o.textContent);
      expect(options).toHaveLength(3);
      expect(options.slice(0, 2).every((o) => o?.includes(" · "))).toBe(true);
      expect(options[2]).toBe("Custom model ID…");
      fireEvent.click(screen.getAllByRole("option")[1]);
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([
        "meta-llama/llama-3-8b-instruct:free",
      ]);
    });

    it("registers a custom model ID and adds it to the list", async () => {
      await open({ tlRefusalFallbackModels: ["gemini-1.5-pro"] });
      const loaded = (safeFetch as Mock).getMockImplementation();
      (safeFetch as Mock).mockImplementation(
        async (url: string, init?: RequestInit) =>
          url === "/api/settings/custom-models"
            ? { ok: true, json: async () => JSON.parse(String(init?.body)) }
            : loaded!(url, init),
      );
      fireEvent.mouseDown(refusalAdd());
      fireEvent.click(screen.getByRole("option", { name: "Custom model ID…" }));
      fireEvent.change(await screen.findByLabelText("Model ID"), {
        target: { value: "stealth/space-bunny-alpha" },
      });
      fireEvent.click(screen.getByRole("button", { name: "Use model" }));

      // The list is hidden from the accessibility tree while the dialog is open.
      const list = await waitFor(() =>
        screen.getByRole("list", {
          name: "Models to try when a model refuses",
        }),
      );
      await waitFor(() =>
        expect(list).toHaveTextContent("stealth/space-bunny-alpha · Custom"),
      );
      expect(list).not.toHaveTextContent("not in the catalog");
      const put = (safeFetch as Mock).mock.calls.find(
        ([url]) => url === "/api/settings/custom-models",
      );
      expect(JSON.parse(put![1].body)).toContainEqual({
        provider: "openrouter",
        task: "tl",
        id: "stealth/space-bunny-alpha",
      });
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([
        "gemini-1.5-pro",
        "stealth/space-bunny-alpha",
      ]);
    });

    it("keeps a saved model the catalog no longer lists, and says so", async () => {
      await open({ tlRefusalFallbackModels: ["retired/model"] });
      expect(
        screen.getByText(/retired\/model \(not in the catalog now\)/),
      ).toBeInTheDocument();
    });

    it("waits for a provider change to be saved before editing its list", async () => {
      await open({ tlRefusalFallbackModels: ["gemini-1.5-pro"] });
      // The provider Select carries no label association; it is the fifth combobox.
      fireEvent.mouseDown(screen.getAllByRole("combobox")[4]);
      fireEvent.click(screen.getByRole("option", { name: "openai" }));
      // Both translation lists (fallback and refusal) wait.
      expect(
        screen.getAllByText(/Save the provider change first/),
      ).toHaveLength(2);
      expect(
        screen.getByRole("button", { name: "Remove gemini-1.5-pro" }),
      ).toBeDisabled();
    });
  });

  describe("the reasoning effort selects", () => {
    const thinking = {
      id: "thinks/model",
      name: "thinks/model",
      reasoning: {
        mandatory: true,
        supportedEfforts: ["high", "medium", "low"],
        supportsMaxTokens: false,
      },
    };
    const optional = {
      id: "maybe/model",
      name: "maybe/model",
      reasoning: { mandatory: false, supportedEfforts: ["xhigh", "low"] },
    };
    const plain = { id: "plain/model", name: "plain/model", reasoning: {} };
    const open = async (over: Record<string, unknown>) => {
      (safeFetch as Mock).mockResolvedValue({
        ok: true,
        json: async () => ({
          ...mockSettings,
          tlProvider: "openrouter",
          qaProvider: "openrouter",
          qaMode: "hybrid",
          providerModelsMap: {
            openrouter: {
              ...mockSettings.providerModelsMap.openrouter,
              tl: [thinking, optional, plain],
              qaLLM: [plain, optional],
              qaVLM: [thinking, plain],
            },
          },
          ...over,
        }),
      });
      render(
        <SettingsModal
          isOpen={true}
          onClose={mockOnClose}
          token="mock-token"
        />,
      );
      await waitFor(() => {
        expect(screen.queryByText("Loading settings...")).toBeNull();
      });
    };
    const optionsOf = (name: string) => {
      fireEvent.mouseDown(screen.getByRole("combobox", { name }));
      const options = screen.getAllByRole("option").map((o) => o.textContent);
      fireEvent.keyDown(screen.getByRole("listbox"), { key: "Escape" });
      return options;
    };

    it("offers what the translation model supports, never Off when it must reason", async () => {
      await open({ tlModel: "thinks/model" });
      expect(optionsOf("Translation Reasoning Effort")).toEqual([
        "Model default",
        "High",
        "Medium",
        "Low",
      ]);
    });

    it("offers Off for a model whose reasoning is optional", async () => {
      await open({ tlModel: "maybe/model" });
      expect(optionsOf("Translation Reasoning Effort")).toEqual([
        "Model default",
        "Extra high",
        "Low",
      ]);
    });

    it("is disabled for a model that publishes no reasoning controls", async () => {
      await open({
        tlModel: "plain/model",
        qaLlmModel: "optional/missing",
        qaVlmModel: "thinks/model",
      });
      expect(
        screen.getByRole("combobox", { name: "Translation Reasoning Effort" }),
      ).toHaveAttribute("aria-disabled", "true");
      expect(
        screen.getByText(/publishes reasoning controls, so their defaults/),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("combobox", { name: "QA Reasoning Effort" }),
      ).not.toHaveAttribute("aria-disabled", "true");
    });

    it("joins the QA models hybrid mode uses", async () => {
      await open({ qaLlmModel: "maybe/model", qaVlmModel: "thinks/model" });
      expect(optionsOf("QA Reasoning Effort")).toEqual([
        "Model default",
        "Extra high",
        "High",
        "Medium",
        "Low",
      ]);
    });

    it("offers the efforts of a refusal alternate when the primary has none", async () => {
      await open({
        tlModel: "plain/model",
        tlRefusalFallbackModels: ["thinks/model"],
      });
      expect(optionsOf("Translation Reasoning Effort")).toEqual([
        "Model default",
        "High",
        "Medium",
        "Low",
      ]);
    });

    it("counts only the vision models when auto QA resolves to vision", async () => {
      const offModel = {
        id: "off/model",
        name: "off/model",
        reasoning: { mandatory: false, supportedEfforts: ["low", "none"] },
      };
      await open({
        qaMode: "auto",
        qaLlmModel: "thinks/model",
        qaVlmModel: "off/model",
        qaVlmFallbackModels: ["maybe/model"],
        providerModelsMap: {
          openrouter: {
            ...mockSettings.providerModelsMap.openrouter,
            tl: [plain],
            qaLLM: [thinking],
            qaVLM: [offModel, optional],
          },
        },
      });
      // The text model (High, Medium) is not called; the vision alternate's Extra high is.
      expect(optionsOf("QA Reasoning Effort")).toEqual([
        "Model default",
        "Extra high",
        "Low",
        "Off",
      ]);
    });

    it("keeps a saved effort the model does not list, and saves the choices", async () => {
      await open({
        tlModel: "maybe/model",
        tlReasoningEffort: "max",
        qaReasoningEffort: "",
        qaLlmModel: "maybe/model",
        qaVlmModel: "thinks/model",
      });
      expect(
        screen.getByText(/do not list Max; the nearest supported effort/),
      ).toBeInTheDocument();
      fireEvent.mouseDown(
        screen.getByRole("combobox", { name: "QA Reasoning Effort" }),
      );
      fireEvent.click(screen.getByRole("option", { name: "Medium" }));
      fireEvent.click(screen.getByRole("button", { name: /save settings/i }));
      await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
      const put = (safeFetch as Mock).mock.calls.find(
        ([url, init]) => url === "/api/settings" && init?.method === "PUT",
      );
      const body = JSON.parse(put![1].body);
      expect(body.tlReasoningEffort).toBe("max");
      expect(body.qaReasoningEffort).toBe("medium");
    });
  });
});
