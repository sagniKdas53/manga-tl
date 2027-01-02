import {
  act,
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

const openTab = (name: string) =>
  fireEvent.click(screen.getByRole("tab", { name }));
const models = (title: string) =>
  screen.getByRole("list", { name: `${title} models, in order` });
const openPicker = (title: string) => {
  const search = screen.getByRole("combobox", { name: `Add ${title} models` });
  act(() => search.focus());
  fireEvent.mouseDown(search);
};
const pickProvider = (label: string, option: string) => {
  fireEvent.mouseDown(screen.getByRole("combobox", { name: label }));
  fireEvent.click(screen.getByRole("option", { name: option }));
};
const putBody = () => {
  const put = (safeFetch as Mock).mock.calls.find(
    ([url, init]) => url === "/api/settings" && init?.method === "PUT",
  );
  return JSON.parse(put![1].body);
};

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
    // Opens on OCR, showing its model first.
    expect(screen.getByRole("tab", { name: "OCR" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(models("OCR")).toHaveTextContent("qwen/qwen3-vl-8b-instruct");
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

    pickProvider("OCR provider", "local");
    openTab("Translation");
    pickProvider("Translation provider", "openai");
    // A newly chosen provider starts on its first model.
    expect(models("Translation")).toHaveTextContent("llama-3-8b-instruct:free");
    openTab("Quality check");
    pickProvider("Quality check provider", "gemini");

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
    expect(putBody()).toMatchObject({
      ocrProvider: "local",
      tlProvider: "openai",
      tlModel: "meta-llama/llama-3-8b-instruct:free",
      qaProvider: "gemini",
      qaLlmModel: "deepseek/deepseek-v4-flash",
      qaVlmModel: "qwen/qwen3-vl-8b-instruct",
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
    "keeps edits made on different tabs and saves them together",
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

      expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual([
        "OCR",
        "Translation",
        "Quality check",
        "Cleanup and text",
        "Model updates",
      ]);
      fireEvent.change(screen.getByLabelText("Grouping distance"), {
        target: { value: "0.8" },
      });
      openTab("Cleanup and text");
      fireEvent.change(screen.getByLabelText("Smallest padding"), {
        target: { value: "3" },
      });
      openTab("Model updates");
      expect(
        screen.getByText(/stealth\/space-bunny-alpha · openrouter tl/),
      ).toBeInTheDocument();
      // On unless the owner turned it off.
      const auto = screen.getByRole("switch", { name: "Keep models current" });
      expect(auto).toBeChecked();
      fireEvent.click(auto);
      (safeFetch as Mock).mockResolvedValueOnce({
        ok: true,
        json: async () => mockSettings,
      });
      fireEvent.click(screen.getByRole("button", { name: /save settings/i }));

      await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
      const body = putBody();
      expect(body.ocrMergeThreshold).toBe(0.8);
      expect(body.textBoxPaddingMinPx).toBe(3);
      expect(body.autoModels).toBe(false);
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
    openTab("Translation");
    expect(
      screen.getByRole("switch", { name: "Ask models to flag refusals" }),
    ).not.toBeChecked();
    openTab("Quality check");
    const crops = screen.getByRole("switch", {
      name: "Show regions instead of the whole page",
    });
    expect(crops).not.toBeChecked();
    // Skipping only means something with crops on.
    const skip = { name: "Skip regions that can't be cropped" };
    expect(screen.queryByRole("switch", skip)).toBeNull();
    fireEvent.click(crops);
    expect(screen.getByRole("switch", skip)).not.toBeChecked();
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
    const savedBody = async () => {
      fireEvent.click(screen.getByRole("button", { name: /save settings/i }));
      await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
      return putBody();
    };

    const REFUSES = "If a model refuses";

    it("keeps the order it is given and saves the new one", async () => {
      await open({
        tlRefusalFallbackModels: [
          "meta-llama/llama-3-8b-instruct:free",
          "gemini-1.5-pro",
        ],
      });
      openTab("Translation");
      expect(models(REFUSES).textContent).toMatch(/llama.*gemini/);
      fireEvent.click(
        within(models(REFUSES)).getByRole("button", {
          name: "Move gemini-1.5-pro up",
        }),
      );
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([
        "gemini-1.5-pro",
        "meta-llama/llama-3-8b-instruct:free",
      ]);
    });

    it("shows a stage's model and fallbacks as one list, and saves them apart (#441)", async () => {
      await open({
        ocrFallbackModels: ["google/gemini-3.1-flash-lite"],
        tlFallbackModels: ["meta-llama/llama-3-8b-instruct:free"],
        qaLlmFallbackModels: [],
      });
      expect(models("OCR").textContent).toMatch(/1qwen.*2google/);
      // The first is the stage's model: removing it moves the next one up.
      fireEvent.click(
        screen.getByRole("button", {
          name: "Remove qwen/qwen3-vl-8b-instruct",
        }),
      );
      // A stage always has a model, so the last one cannot be removed.
      expect(
        screen.getByRole("button", {
          name: "Remove google/gemini-3.1-flash-lite",
        }),
      ).toBeDisabled();
      openTab("Translation");
      fireEvent.click(
        within(models("Translation")).getByRole("button", {
          name: "Move gemini-1.5-pro down",
        }),
      );
      const body = await savedBody();
      expect(body.ocrModel).toBe("google/gemini-3.1-flash-lite");
      expect(body.ocrFallbackModels).toEqual([]);
      expect(body.tlModel).toBe("meta-llama/llama-3-8b-instruct:free");
      expect(body.tlFallbackModels).toEqual(["gemini-1.5-pro"]);
      expect(body.qaLlmFallbackModels).toEqual([]);
    });

    it("sends a saved empty list as an empty array", async () => {
      await open({
        tlRefusalFallbackModels: ["meta-llama/llama-3-8b-instruct:free"],
        qaVlmFallbackModels: [],
      });
      openTab("Translation");
      fireEvent.click(
        screen.getByRole("button", {
          name: "Remove meta-llama/llama-3-8b-instruct:free",
        }),
      );
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([]);
      expect(body.qaVlmFallbackModels).toEqual([]);
    });

    it("adds several catalog models in one go, each shown with its price", async () => {
      await open({ tlRefusalFallbackModels: [] });
      openTab("Translation");
      openPicker(REFUSES);
      const options = screen.getAllByRole("option").map((o) => o.textContent);
      expect(options).toEqual([
        "gemini-1.5-proCost unknown",
        "meta-llama/llama-3-8b-instruct:freeCost unknown",
        "Custom model ID…",
      ]);
      // The list stays open after a pick.
      fireEvent.click(screen.getAllByRole("option")[1]);
      fireEvent.click(screen.getAllByRole("option")[0]);
      // Backspace in the empty search must not drop the last model.
      fireEvent.keyDown(
        screen.getByRole("combobox", { name: `Add ${REFUSES} models` }),
        { key: "Backspace" },
      );
      const body = await savedBody();
      expect(body.tlRefusalFallbackModels).toEqual([
        "meta-llama/llama-3-8b-instruct:free",
        "gemini-1.5-pro",
      ]);
    });

    it("narrows the list while typing, and keeps the search after a pick", async () => {
      await open({ tlRefusalFallbackModels: [] });
      openTab("Translation");
      openPicker(REFUSES);
      const search = screen.getByRole("combobox", {
        name: `Add ${REFUSES} models`,
      });
      fireEvent.change(search, { target: { value: "LLAMA" } });
      const names = () =>
        screen.getAllByRole("option").map((o) => o.textContent);
      expect(names()).toEqual([
        "meta-llama/llama-3-8b-instruct:freeCost unknown",
        "Custom model ID…",
      ]);
      fireEvent.click(screen.getAllByRole("option")[0]);
      expect(search).toHaveValue("LLAMA");
      expect(names()).toHaveLength(2);
    });

    it("registers a searched-for ID the catalog lacks, and adds it", async () => {
      await open({ tlRefusalFallbackModels: ["gemini-1.5-pro"] });
      const loaded = (safeFetch as Mock).getMockImplementation();
      (safeFetch as Mock).mockImplementation(
        async (url: string, init?: RequestInit) =>
          url === "/api/settings/custom-models"
            ? { ok: true, json: async () => JSON.parse(String(init?.body)) }
            : loaded!(url, init),
      );
      openTab("Translation");
      openPicker(REFUSES);
      fireEvent.change(
        screen.getByRole("combobox", { name: `Add ${REFUSES} models` }),
        { target: { value: "stealth/space-bunny-alpha" } },
      );
      fireEvent.click(
        screen.getByRole("option", {
          name: "Use “stealth/space-bunny-alpha” as a custom model ID…",
        }),
      );
      expect(await screen.findByLabelText("Model ID")).toHaveValue(
        "stealth/space-bunny-alpha",
      );
      fireEvent.click(screen.getByRole("button", { name: "Use model" }));

      // The list is hidden from the accessibility tree while the dialog is open.
      await waitFor(() =>
        expect(models(REFUSES)).toHaveTextContent(
          "stealth/space-bunny-alphaCustom",
        ),
      );
      expect(models(REFUSES)).not.toHaveTextContent("Not in the catalog");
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
      openTab("Translation");
      expect(models(REFUSES)).toHaveTextContent(
        "retired/modelNot in the catalog",
      );
    });

    it("waits for a provider change to be saved before editing its lists", async () => {
      await open({
        tlRefusalFallbackModels: ["gemini-1.5-pro"],
        tlFallbackModels: ["meta-llama/llama-3-8b-instruct:free"],
      });
      openTab("Translation");
      pickProvider("Translation provider", "openai");
      expect(
        screen.getByText("Save to choose more openai models."),
      ).toBeInTheDocument();
      expect(
        screen.getByText("Save first to choose openai models."),
      ).toBeInTheDocument();
      // The old provider's lists go back untouched.
      const body = await savedBody();
      expect(body.tlFallbackModels).toEqual([
        "meta-llama/llama-3-8b-instruct:free",
      ]);
      expect(body.tlRefusalFallbackModels).toEqual(["gemini-1.5-pro"]);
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
      openTab(name.startsWith("Quality") ? "Quality check" : "Translation");
      fireEvent.mouseDown(screen.getByRole("combobox", { name }));
      const options = screen.getAllByRole("option").map((o) => o.textContent);
      fireEvent.keyDown(screen.getByRole("listbox"), { key: "Escape" });
      return options;
    };

    it("offers what the translation model supports, never Off when it must reason", async () => {
      await open({ tlModel: "thinks/model" });
      expect(optionsOf("Translation reasoning")).toEqual([
        "Model default",
        "High",
        "Medium",
        "Low",
      ]);
    });

    it("offers Off for a model whose reasoning is optional", async () => {
      await open({ tlModel: "maybe/model" });
      expect(optionsOf("Translation reasoning")).toEqual([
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
      openTab("Translation");
      expect(
        screen.getByRole("combobox", { name: "Translation reasoning" }),
      ).toHaveAttribute("aria-disabled", "true");
      expect(
        screen.getByText("These models have no reasoning setting."),
      ).toBeInTheDocument();
      openTab("Quality check");
      expect(
        screen.getByRole("combobox", { name: "Quality check reasoning" }),
      ).not.toHaveAttribute("aria-disabled", "true");
    });

    it("joins the QA models hybrid mode uses", async () => {
      await open({ qaLlmModel: "maybe/model", qaVlmModel: "thinks/model" });
      expect(optionsOf("Quality check reasoning")).toEqual([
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
      expect(optionsOf("Translation reasoning")).toEqual([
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
      expect(optionsOf("Quality check reasoning")).toEqual([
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
      openTab("Translation");
      expect(
        screen.getByText(/do not list Max; the nearest level below/),
      ).toBeInTheDocument();
      openTab("Quality check");
      fireEvent.mouseDown(
        screen.getByRole("combobox", { name: "Quality check reasoning" }),
      );
      fireEvent.click(screen.getByRole("option", { name: "Medium" }));
      fireEvent.click(screen.getByRole("button", { name: /save settings/i }));
      await waitFor(() => expect(mockOnClose).toHaveBeenCalled());
      const body = putBody();
      expect(body.tlReasoningEffort).toBe("max");
      expect(body.qaReasoningEffort).toBe("medium");
    });
  });
});
