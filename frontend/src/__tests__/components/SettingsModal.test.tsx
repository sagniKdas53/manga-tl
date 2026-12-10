import { render, screen, fireEvent, waitFor } from "@testing-library/react";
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
    expect(screen.getAllByRole("combobox")).toHaveLength(16);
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
    // 0=OCR Provider, 1=OCR Model, 2=Angle Tilted Text, 3=TL Provider, 4=TL Model,
    // 5=Ask Models to Flag Refusals, 6=QA Provider, 7=QA Mode, 8=QA LLM Model, 9=QA VLM Model,
    // 10=Vision QA Shows, 11=Region That Can't Be Cropped, then Cleanup, Erase Text Outlines,
    // Routing Strategy and Use Fallback Models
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
    change(3, "openai");
    change(4, "meta-llama/llama-3-8b-instruct:free");
    change(6, "gemini");
    change(8, "deepseek/deepseek-v4-flash");
    change(9, "qwen/qwen3-vl-8b-instruct");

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
});
