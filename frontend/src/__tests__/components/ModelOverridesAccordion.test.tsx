import { useState } from "react";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import ModelOverridesAccordion, {
  type ModelOverridesValue,
  type InheritedModelSettings,
} from "../../components/ModelOverridesAccordion";
import type { CustomModel, SystemSettingsDto } from "../../types";
import { registerCustomModel } from "../../utils/customModels";

vi.mock("../../utils/customModels", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../utils/customModels")>()),
  registerCustomModel: vi.fn(async (entry: CustomModel) => [entry]),
}));

const settings = {
  ocrProvider: "openrouter",
  ocrModel: "ocr-model-1",
  tlProvider: "openrouter",
  tlModel: "tl-model-1",
  qaProvider: "openrouter",
  qaLlmModel: "qa-llm-1",
  qaVlmModel: "qa-vlm-1",
  qaMode: "auto",
  routingStrategy: "lowest-cost",
  useFallbackModels: true,
  activeProviders: ["openrouter", "gemini"],
  activeOcrProviders: ["local", "openrouter"],
  ocrVlmModelList: ["ocr-model-1"],
  tlLlmModelList: ["tl-model-1"],
  qaLlmModelList: ["qa-llm-1"],
  qaVlmModelList: ["qa-vlm-1"],
} as SystemSettingsDto;

const emptyValue: ModelOverridesValue = {
  ocrProvider: "",
  ocrModel: "",
  tlProvider: "",
  tlModel: "",
  qaProvider: "",
  qaLlmModel: "",
  qaVlmModel: "",
  qaMode: "",
  routingStrategy: "",
  cleanupMode: "",
  ocrMergeThreshold: null,
  ocrTextAngle: null,
  cleanupHaloGrow: null,
  useFallbackModels: null,
  tlRefusalFallbackModels: null,
  fallbackModels: {},
};

const Harness = ({
  inherited,
  initialValue,
  settingsDto = settings,
}: {
  inherited: InheritedModelSettings;
  initialValue?: Partial<ModelOverridesValue>;
  settingsDto?: SystemSettingsDto;
}) => {
  const [value, setValue] = useState<ModelOverridesValue>({
    ...emptyValue,
    ...initialValue,
  });
  return (
    <ModelOverridesAccordion
      expanded
      onToggle={() => {}}
      settings={settingsDto}
      inherited={inherited}
      value={value}
      onChange={(field, fieldValue) =>
        setValue((prev) => ({ ...prev, [field]: fieldValue }))
      }
    />
  );
};

const getSelectByLabel = (labelText: string) => {
  const label = screen.getByText(labelText, { selector: "label" });
  const formControl = label.closest(".MuiFormControl-root");
  const combobox = formControl?.querySelector('[role="combobox"]');
  if (!combobox) throw new Error(`No combobox found for label ${labelText}`);
  return combobox as HTMLElement;
};

const getFallbackSelect = () => getSelectByLabel("Use Fallback Models");

describe("ModelOverridesAccordion", () => {
  it("renders the summary with overridden/inherited counts", () => {
    render(<Harness inherited={{}} />);
    expect(screen.getByText("Model Overrides (Optional)")).toBeInTheDocument();
    expect(screen.getByText("0 overridden, 19 inherited")).toBeInTheDocument();
  });

  it("shows the inherited value for non-overridden selects", () => {
    render(<Harness inherited={{ ocrProvider: "local" }} />);
    expect(getSelectByLabel("OCR Provider").textContent).toBe("local");
  });

  it("displays the inherited fallback value (Enabled) instead of a blank select", () => {
    render(<Harness inherited={{ useFallbackModels: true }} />);
    expect(getFallbackSelect().textContent).toBe("Enabled");
  });

  it("displays the inherited fallback value (Disabled) instead of a blank select", () => {
    render(<Harness inherited={{ useFallbackModels: false }} />);
    expect(getFallbackSelect().textContent).toBe("Disabled");
  });

  it("defaults to Enabled when no inherited fallback value is available", () => {
    render(<Harness inherited={{}} />);
    expect(getFallbackSelect().textContent).toBe("Enabled");
  });

  it("only offers Enabled and Disabled options (no Inherit entry)", async () => {
    render(<Harness inherited={{ useFallbackModels: true }} />);

    fireEvent.mouseDown(getFallbackSelect());
    await waitFor(() =>
      expect(screen.getByRole("listbox")).toBeInTheDocument(),
    );

    const options = screen.getAllByRole("option");
    expect(options.map((o) => o.textContent)).toEqual(["Enabled", "Disabled"]);
    expect(
      screen.queryByRole("option", { name: /Inherit/ }),
    ).not.toBeInTheDocument();
  });

  it("sets an explicit override on change and the clear button reverts to inherit", async () => {
    render(<Harness inherited={{ useFallbackModels: true }} />);

    // No clear buttons while nothing is overridden
    expect(document.querySelectorAll('[data-testid="CloseIcon"]').length).toBe(
      0,
    );

    fireEvent.mouseDown(getFallbackSelect());
    await waitFor(() =>
      expect(screen.getByRole("listbox")).toBeInTheDocument(),
    );
    fireEvent.click(screen.getByRole("option", { name: "Disabled" }));

    // Override applied: shows the overridden value, chip counts it, X appears
    expect(getFallbackSelect().textContent).toBe("Disabled");
    expect(screen.getByText("1 overridden, 18 inherited")).toBeInTheDocument();
    const clearBtns = document.querySelectorAll('[data-testid="CloseIcon"]');
    expect(clearBtns.length).toBe(1);

    // Clearing reverts to displaying the inherited value
    fireEvent.click(clearBtns[0]);
    expect(getFallbackSelect().textContent).toBe("Enabled");
    expect(screen.getByText("0 overridden, 19 inherited")).toBeInTheDocument();
    expect(document.querySelectorAll('[data-testid="CloseIcon"]').length).toBe(
      0,
    );
  });

  it("respects an explicit override matching the inherited value", async () => {
    render(
      <Harness
        inherited={{ useFallbackModels: true }}
        initialValue={{ useFallbackModels: true }}
      />,
    );
    expect(getFallbackSelect().textContent).toBe("Enabled");
    // Still counts as overridden because the value is explicitly set
    expect(screen.getByText("1 overridden, 18 inherited")).toBeInTheDocument();
    expect(document.querySelectorAll('[data-testid="CloseIcon"]').length).toBe(
      1,
    );
  });

  // AUDIT-F6: these clear-override buttons are icon-only and had no accessible name at all --
  // no aria-label, no Tooltip, no title. A screen reader announced ten identical "button"s.
  it("names each clear-override button", () => {
    render(
      <Harness
        inherited={{}}
        initialValue={{ ocrProvider: "local", qaMode: "llm" }}
      />,
    );

    expect(
      screen.getByRole("button", { name: "Clear OCR Provider override" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Clear QA Mode override" }),
    ).toBeInTheDocument();
  });

  it("shows model prices and free-credit labels in the picker", async () => {
    const pricedSettings = {
      ...settings,
      providerModelsMap: {
        openrouter: {
          tl: [
            {
              id: "paid/model",
              name: "Paid model",
              free: false,
              pricing: {
                promptPerMillion: 0.25,
                completionPerMillion: 1.5,
              },
            },
            { id: "free/model", name: "Free model", free: true },
          ],
          qaLLM: [{ id: "qa-llm-1", name: "QA LLM", free: true }],
          qaVLM: [{ id: "qa-vlm-1", name: "QA VLM", free: true }],
          ocr: [{ id: "ocr-model-1", name: "OCR", free: true }],
        },
        gemini: {},
        local: {
          ocr: [
            {
              id: "PP-OCRv6",
              name: "PP-OCRv6",
              free: true,
              pricing: { note: "Free credits" },
            },
          ],
        },
      },
    } as SystemSettingsDto;

    render(
      <ModelOverridesAccordion
        expanded
        onToggle={() => {}}
        settings={pricedSettings}
        inherited={{}}
        value={emptyValue}
        onChange={() => {}}
      />,
    );

    fireEvent.mouseDown(getSelectByLabel("TL LLM Model"));
    await waitFor(() =>
      expect(screen.getByRole("listbox")).toBeInTheDocument(),
    );

    expect(
      screen.getByRole("option", {
        name: "Paid model · $0.250/M input · $1.50/M output",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "Free model · Free" }),
    ).toBeInTheDocument();
  });

  it("puts the OCR grouping threshold third, inherits it, and counts an override", () => {
    render(
      <Harness
        inherited={{ ocrMergeThreshold: 0.5 }}
        initialValue={{}}
      />,
    );
    const field = screen.getByLabelText("OCR Grouping Threshold");
    expect(field).toHaveValue(0.5);

    // Third in the grid, right after the two OCR fields it tunes.
    const labels = Array.from(document.querySelectorAll("label")).map(
      (l) => l.textContent,
    );
    expect(labels.slice(0, 3)).toEqual([
      "OCR Provider",
      "OCR VLM Model",
      "OCR Grouping Threshold",
    ]);

    fireEvent.change(field, { target: { value: "0.9" } });
    expect(field).toHaveValue(0.9);
    expect(screen.getByText("1 overridden, 18 inherited")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", {
        name: "Clear OCR Grouping Threshold override",
      }),
    );
    expect(field).toHaveValue(0.5);
  });

  it("groups the fields into whole rows: OCR & Cleanup, then Translation & QA", () => {
    render(<Harness inherited={{}} />);
    const details = document.querySelector(".MuiAccordionDetails-root");
    if (!details) throw new Error("no accordion details");
    // Each grid cell is a heading or a field; a heading spans both columns.
    const cells = Array.from(details.children).map(
      (cell) =>
        cell.querySelector("label")?.textContent ?? `# ${cell.textContent}`,
    );
    // The refusal list is a whole row of its own, after the paired fields.
    expect(cells.pop()).toMatch(/^# Models to try when a model refuses/);
    // Before it, the translation and QA "models to try next" lists, whole rows too (#441); the
    // OCR one closes the OCR group.
    for (const stage of ["Vision QA", "Text QA", "Translation"]) {
      expect(cells.pop()).toMatch(new RegExp(`^# ${stage} models to try next`));
    }
    expect(cells.splice(7, 1)[0]).toMatch(/^# OCR models to try next/);
    expect(cells).toEqual([
      "# OCR & Cleanup",
      "OCR Provider",
      "OCR VLM Model",
      "OCR Grouping Threshold",
      "Angle Tilted Text",
      "Cleanup Mode",
      "Erase Text Outlines",
      "# Translation & QA",
      "TL Provider",
      "TL LLM Model",
      "QA Provider",
      "QA Mode",
      "QA LLM Model",
      "QA VLM Model",
      "Routing Strategy",
      "Use Fallback Models",
    ]);
    // No hole: every group has an even number of fields.
    const groups = cells
      .join("|")
      .split(/\|?# [^|]+\|?/)
      .filter(Boolean);
    for (const group of groups) {
      expect(group.split("|").length % 2).toBe(0);
    }
  });

  it("inherits Erase Text Outlines, overrides it, and clears it", async () => {
    render(<Harness inherited={{ cleanupHaloGrow: false }} />);
    expect(getSelectByLabel("Erase Text Outlines")).toHaveTextContent(
      "Disabled",
    );

    fireEvent.mouseDown(getSelectByLabel("Erase Text Outlines"));
    fireEvent.click(await screen.findByRole("option", { name: "Enabled" }));
    expect(getSelectByLabel("Erase Text Outlines")).toHaveTextContent(
      "Enabled",
    );
    expect(screen.getByText("1 overridden, 18 inherited")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", {
        name: "Clear Erase Text Outlines override",
      }),
    );
    expect(getSelectByLabel("Erase Text Outlines")).toHaveTextContent(
      "Disabled",
    );
  });

  it("disables Erase Text Outlines while cleanup is off", () => {
    render(
      <Harness
        inherited={{ cleanupMode: "off" }}
        initialValue={{}}
      />,
    );
    expect(getSelectByLabel("Erase Text Outlines")).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  it("takes a custom model ID, registers it, and selects it", async () => {
    render(<Harness inherited={{ tlProvider: "openrouter" }} />);

    fireEvent.mouseDown(getSelectByLabel("TL LLM Model"));
    fireEvent.click(
      await screen.findByRole("option", { name: "Custom model ID…" }),
    );
    fireEvent.change(await screen.findByLabelText("Model ID"), {
      target: { value: " stealth/space-bunny-alpha " },
    });
    fireEvent.click(screen.getByRole("button", { name: "Use model" }));

    await waitFor(() =>
      expect(getSelectByLabel("TL LLM Model").textContent).toBe(
        "stealth/space-bunny-alpha · Custom · price unknown",
      ),
    );
    expect(registerCustomModel).toHaveBeenCalledWith(
      { provider: "openrouter", task: "tl", id: "stealth/space-bunny-alpha" },
      undefined,
    );
  });

  it("adds a custom model ID to the refusal list and lists it as custom", async () => {
    const tlSettings = {
      ...settings,
      providerModelsMap: {
        openrouter: { tl: [{ id: "alt-a", name: "Alt A" }] },
      },
    } as unknown as SystemSettingsDto;
    render(
      <Harness
        inherited={{ tlProvider: "openrouter" }}
        initialValue={{ tlRefusalFallbackModels: ["alt-a"] }}
        settingsDto={tlSettings}
      />,
    );

    fireEvent.mouseDown(getSelectByLabel("Add a model"));
    fireEvent.click(
      await screen.findByRole("option", { name: "Custom model ID…" }),
    );
    fireEvent.change(await screen.findByLabelText("Model ID"), {
      target: { value: "stealth/space-bunny-alpha" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Use model" }));

    const list = await screen.findByRole("list", {
      name: "Models to try when a model refuses",
    });
    await waitFor(() =>
      expect(list).toHaveTextContent(
        "stealth/space-bunny-alpha · Custom · price unknown",
      ),
    );
    expect(list).toHaveTextContent("Alt A");
    expect(list).not.toHaveTextContent("not in the catalog");
    expect(registerCustomModel).toHaveBeenCalledWith(
      { provider: "openrouter", task: "tl", id: "stealth/space-bunny-alpha" },
      undefined,
    );
  });

  it("inherits the refusal list, overrides it from the inherited list, and clears it", async () => {
    const tlSettings = {
      ...settings,
      providerModelsMap: {
        openrouter: {
          tl: [
            { id: "tl-model-1", name: "TL one" },
            { id: "alt-a", name: "Alt A" },
            { id: "alt-b", name: "Alt B" },
          ],
        },
      },
    } as unknown as SystemSettingsDto;
    const onChange = vi.fn();
    const { rerender } = render(
      <ModelOverridesAccordion
        expanded
        onToggle={() => {}}
        settings={tlSettings}
        inherited={{ tlRefusalFallbackModels: ["alt-a"] }}
        value={emptyValue}
        onChange={onChange}
      />,
    );
    expect(screen.getByText("Inherited: alt-a")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set a list here" }));
    expect(onChange).toHaveBeenCalledWith("tlRefusalFallbackModels", ["alt-a"]);

    rerender(
      <ModelOverridesAccordion
        expanded
        onToggle={() => {}}
        settings={tlSettings}
        inherited={{ tlRefusalFallbackModels: ["alt-a"] }}
        value={{ ...emptyValue, tlRefusalFallbackModels: [] }}
        onChange={onChange}
      />,
    );
    expect(screen.getByText("1 overridden, 18 inherited")).toBeInTheDocument();
    expect(
      screen.getByText(
        "None. A declined line is retried once on the same model without context.",
      ),
    ).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", {
        name: "Clear Models to try when a model refuses override",
      }),
    );
    expect(onChange).toHaveBeenLastCalledWith("tlRefusalFallbackModels", null);
  });

  it("does not claim the parent's refusal list under another translation provider", () => {
    render(
      <Harness
        inherited={{
          tlProvider: "openrouter",
          tlRefusalFallbackModels: ["alt-a"],
        }}
        initialValue={{ tlProvider: "gemini" }}
      />,
    );
    // The refusal row and the translation fallback row (#441) both say so.
    expect(
      screen.getAllByText(
        "Inherited: the list saved for gemini in System Settings.",
      ),
    ).toHaveLength(2);
  });

  it("keeps a series' own refusal list under another translation provider", () => {
    render(
      <Harness
        inherited={{
          tlProvider: "openrouter",
          tlRefusalFallbackModels: ["series-alt"],
          tlRefusalFallbackModelsFromSeries: true,
        }}
        initialValue={{ tlProvider: "gemini" }}
      />,
    );
    expect(screen.getByText("Inherited: series-alt")).toBeInTheDocument();
  });

  it("hides the refusal list when asked (archive import)", () => {
    render(
      <ModelOverridesAccordion
        expanded
        onToggle={() => {}}
        settings={settings}
        inherited={{}}
        value={emptyValue}
        onChange={() => {}}
        showRefusalList={false}
      />,
    );
    expect(
      screen.queryByText("Models to try when a model refuses"),
    ).not.toBeInTheDocument();
  });
});

describe("ModelOverridesAccordion fallback lists (#441)", () => {
  it("shows the inherited list, sets one here and clears it", () => {
    render(
      <Harness
        inherited={{
          tlProvider: "openrouter",
          fallbackModels: { tl: ["fb-a"] },
        }}
      />,
    );
    expect(screen.getByText("Inherited: fb-a")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", {
        name: "Set Translation models to try next here",
      }),
    );
    expect(
      screen.getByRole("list", { name: "Translation models to try next" }),
    ).toHaveTextContent("fb-a");
    expect(screen.getByText("1 overridden, 18 inherited")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", {
        name: "Clear Translation models to try next override",
      }),
    );
    expect(screen.getByText("Inherited: fb-a")).toBeInTheDocument();
    expect(screen.getByText("0 overridden, 19 inherited")).toBeInTheDocument();
  });

  it("says none when the parent's list is empty, and keeps a series' list under another provider", () => {
    render(
      <Harness
        inherited={{
          ocrProvider: "openrouter",
          fallbackModels: { ocr: [], qaLlm: ["series-qa"] },
          fallbackModelsFromSeries: { qaLlm: true },
        }}
        initialValue={{ qaProvider: "gemini" }}
      />,
    );
    expect(screen.getByText("Inherited: none.")).toBeInTheDocument();
    expect(screen.getByText("Inherited: series-qa")).toBeInTheDocument();
  });
});
