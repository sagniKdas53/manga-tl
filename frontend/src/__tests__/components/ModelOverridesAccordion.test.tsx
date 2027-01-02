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

const openTab = (name: RegExp | string) =>
  fireEvent.click(screen.getByRole("tab", { name }));
const models = (title: string) =>
  screen.getByRole("list", { name: `${title} models, in order` });
const openPicker = (title: string) =>
  fireEvent.mouseDown(
    screen.getByRole("combobox", { name: new RegExp(`${title} model`) }),
  );
const resetButton = (label: string) =>
  screen.queryByRole("button", { name: `Clear ${label} override` });
const REFUSES = "If a model refuses";

/** A catalog of plain translation models under openrouter. */
const withModels = (...ids: string[]) =>
  ({
    ...settings,
    providerModelsMap: {
      openrouter: { tl: ids.map((id) => ({ id, name: id })) },
      gemini: { tl: [{ id: "gem-1", name: "gem-1" }] },
    },
  }) as unknown as SystemSettingsDto;

describe("ModelOverridesAccordion", () => {
  it("says everything is inherited until something is set here", () => {
    render(<Harness inherited={{}} />);
    expect(screen.getByText("Models and processing")).toBeInTheDocument();
    expect(screen.getByText("All inherited")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Clear / })).toBeNull();
  });

  it("shows the inherited value of a field that is not set here", () => {
    render(<Harness inherited={{ ocrProvider: "local" }} />);
    expect(
      screen.getByRole("combobox", { name: "OCR provider" }),
    ).toHaveTextContent("local");
  });

  it.each([
    [true, true],
    [false, false],
    [undefined, true],
  ])("inherits Use fallback models %s as %s", (inheritedValue, shown) => {
    render(<Harness inherited={{ useFallbackModels: inheritedValue }} />);
    openTab("Translation");
    const toggle = screen.getByRole("switch", { name: "Use fallback models" });
    if (shown) expect(toggle).toBeChecked();
    else expect(toggle).not.toBeChecked();
  });

  it("sets a value here, counts it on its tab, and goes back to inheriting", () => {
    render(<Harness inherited={{ useFallbackModels: true }} />);
    openTab("Translation");
    const toggle = screen.getByRole("switch", { name: "Use fallback models" });
    fireEvent.click(toggle);
    expect(toggle).not.toBeChecked();
    expect(screen.getByText("1 set here")).toBeInTheDocument();
    expect(
      screen.getByRole("tab", { name: "Translation (1)" }),
    ).toBeInTheDocument();

    fireEvent.click(resetButton("Use fallback models")!);
    expect(toggle).toBeChecked();
    expect(screen.getByText("All inherited")).toBeInTheDocument();
  });

  it("counts a value set here even when it matches the inherited one", () => {
    render(
      <Harness
        inherited={{ useFallbackModels: true }}
        initialValue={{ useFallbackModels: true }}
      />,
    );
    expect(screen.getByText("1 set here")).toBeInTheDocument();
    openTab(/Translation/);
    expect(resetButton("Use fallback models")).toBeInTheDocument();
  });

  // AUDIT-F6: icon-only buttons need a name of their own.
  it("names each reset button", () => {
    render(
      <Harness
        inherited={{}}
        initialValue={{ ocrProvider: "local", qaMode: "llm" }}
      />,
    );
    expect(resetButton("OCR")).toBeInTheDocument();
    openTab(/Quality check/);
    expect(resetButton("Check translations with")).toBeInTheDocument();
  });

  it("shows model prices and free-credit labels in the picker, free ones first", () => {
    const priced = {
      ...settings,
      providerModelsMap: {
        openrouter: {
          tl: [
            {
              id: "paid/model",
              name: "Paid model",
              free: false,
              pricing: { promptPerMillion: 0.25, completionPerMillion: 1.5 },
            },
            { id: "free/model", name: "Free model", free: true },
          ],
        },
      },
    } as unknown as SystemSettingsDto;
    render(
      <Harness
        inherited={{}}
        settingsDto={priced}
      />,
    );
    openTab("Translation");
    openPicker("Add Translation");
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual([
      "Free modelFree",
      "Paid model$0.250/M input · $1.50/M output",
      "Custom model ID…",
    ]);
  });

  it("inherits the grouping distance, overrides it and clears it", () => {
    render(<Harness inherited={{ ocrMergeThreshold: 0.5 }} />);
    const field = screen.getByLabelText("Grouping distance");
    expect(field).toHaveValue(0.5);
    fireEvent.change(field, { target: { value: "0.9" } });
    expect(field).toHaveValue(0.9);
    expect(screen.getByText("1 set here")).toBeInTheDocument();
    fireEvent.click(resetButton("Grouping distance")!);
    expect(field).toHaveValue(0.5);
  });

  it("lets a small grouping distance be typed, and lifts it to the floor on blur", () => {
    render(<Harness inherited={{ ocrMergeThreshold: 0.5 }} />);
    const field = screen.getByLabelText("Grouping distance");
    fireEvent.change(field, { target: { value: "0" } });
    expect(field).toHaveValue(0);
    fireEvent.blur(field);
    expect(field).toHaveValue(0.05);
  });

  it("inherits Erase text outlines, overrides it, and clears it", () => {
    render(<Harness inherited={{ cleanupHaloGrow: false }} />);
    const toggle = screen.getByRole("switch", { name: "Erase text outlines" });
    expect(toggle).not.toBeChecked();
    fireEvent.click(toggle);
    expect(toggle).toBeChecked();
    fireEvent.click(resetButton("Erase text outlines")!);
    expect(toggle).not.toBeChecked();
  });

  it("disables Erase text outlines while cleanup is off", () => {
    render(<Harness inherited={{ cleanupMode: "off" }} />);
    expect(
      screen.getByRole("switch", { name: "Erase text outlines" }),
    ).toBeDisabled();
  });

  it("says why a QA model is not used under the mode in force", () => {
    render(<Harness inherited={{ qaMode: "llm", qaLlmModel: "qa-llm-1" }} />);
    openTab("Quality check");
    expect(
      screen.getByText("Not used: quality check reads text only."),
    ).toBeInTheDocument();
    expect(models("Text check")).toBeInTheDocument();
  });

  it("adds a custom model ID, registers it, and lists it as custom", async () => {
    render(
      <Harness
        inherited={{ tlProvider: "openrouter" }}
        initialValue={{ tlRefusalFallbackModels: ["alt-a"] }}
        settingsDto={withModels("alt-a")}
      />,
    );
    openTab(/Translation/);
    openPicker(`Add ${REFUSES}`);
    fireEvent.click(screen.getByRole("option", { name: "Custom model ID…" }));
    fireEvent.change(await screen.findByLabelText("Model ID"), {
      target: { value: " stealth/space-bunny-alpha " },
    });
    fireEvent.click(screen.getByRole("button", { name: "Use model" }));

    await waitFor(() =>
      expect(models(REFUSES)).toHaveTextContent(
        "stealth/space-bunny-alphaCustom · price unknown",
      ),
    );
    expect(models(REFUSES)).toHaveTextContent("alt-a");
    expect(registerCustomModel).toHaveBeenCalledWith(
      { provider: "openrouter", task: "tl", id: "stealth/space-bunny-alpha" },
      undefined,
    );
  });

  it("starts the refusal list from the inherited one, and clears it", () => {
    render(
      <Harness
        inherited={{ tlRefusalFallbackModels: ["alt-a", "alt-b"] }}
        settingsDto={withModels("tl-model-1", "alt-a", "alt-b")}
      />,
    );
    openTab("Translation");
    expect(resetButton(REFUSES)).toBeNull();
    const remove = (id: string) =>
      fireEvent.click(screen.getByRole("button", { name: `Remove ${id}` }));
    remove("alt-a");
    expect(models(REFUSES).textContent).toMatch(/^1alt-b/);
    remove("alt-b");
    // An empty list here means none, not "inherit".
    expect(screen.getByText(/^None\. The same model/)).toBeInTheDocument();
    expect(screen.getByText("1 set here")).toBeInTheDocument();
    fireEvent.click(resetButton(REFUSES)!);
    expect(models(REFUSES).textContent).toMatch(/1alt-a.*2alt-b/);
  });

  it("does not claim the parent's lists under another translation provider", () => {
    render(
      <Harness
        inherited={{
          tlProvider: "openrouter",
          tlRefusalFallbackModels: ["alt-a"],
          fallbackModels: { tl: ["fb-a"] },
        }}
        initialValue={{ tlProvider: "gemini", tlModel: "gem-1" }}
        settingsDto={withModels("alt-a", "fb-a")}
      />,
    );
    openTab(/Translation/);
    expect(
      screen.getByText("The gemini list from System Settings."),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Then the gemini list from System Settings."),
    ).toBeInTheDocument();
    expect(models("Translation")).not.toHaveTextContent("fb-a");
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
    openTab(/Translation/);
    expect(models(REFUSES)).toHaveTextContent("series-alt");
  });

  it("offers one model and no lists for an archive import", () => {
    const onChange = vi.fn();
    render(
      <ModelOverridesAccordion
        expanded
        onToggle={() => {}}
        settings={withModels("tl-model-1", "other")}
        inherited={{ tlModel: "tl-model-1", fallbackModels: { tl: ["fb-a"] } }}
        value={emptyValue}
        onChange={onChange}
        showRefusalList={false}
        showFallbackLists={false}
      />,
    );
    openTab("Translation");
    expect(screen.queryByText(REFUSES)).toBeNull();
    expect(models("Translation")).not.toHaveTextContent("fb-a");
    openPicker("Change the Translation");
    fireEvent.click(screen.getByRole("option", { name: /^other/ }));
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledWith("tlModel", "other");
  });
});

describe("ModelOverridesAccordion ranked lists (#441)", () => {
  const inherited = {
    tlProvider: "openrouter",
    tlModel: "main",
    fallbackModels: { tl: ["fb-a", "fb-b"] },
  };
  const setup = () => {
    const onChange = vi.fn();
    render(
      <ModelOverridesAccordion
        expanded
        onToggle={() => {}}
        settings={withModels("main", "fb-a", "fb-b", "gem-1")}
        inherited={inherited}
        value={emptyValue}
        onChange={onChange}
      />,
    );
    openTab("Translation");
    return onChange;
  };
  const click = (name: string) =>
    fireEvent.click(screen.getByRole("button", { name }));

  it("shows the inherited model and fallbacks as one list", () => {
    setup();
    expect(models("Translation").textContent).toMatch(/1main.*2fb-a.*3fb-b/);
  });

  it("leaves the model inherited when only the fallbacks change", () => {
    const onChange = setup();
    click("Move fb-b up");
    expect(onChange.mock.calls).toEqual([
      ["fallbackModels", { tl: ["fb-b", "fb-a"] }],
    ]);
  });

  it("sets both when a fallback becomes the model", () => {
    const onChange = setup();
    click("Move fb-a up");
    expect(onChange.mock.calls).toEqual([
      ["tlModel", "fb-a"],
      ["fallbackModels", { tl: ["main", "fb-b"] }],
    ]);
  });

  it("drops a list set here when the provider changes, and clears all of a stage at once", () => {
    render(
      <Harness
        inherited={inherited}
        initialValue={{ tlModel: "fb-b", fallbackModels: { tl: ["fb-a"] } }}
        settingsDto={withModels("main", "fb-a", "fb-b")}
      />,
    );
    openTab(/Translation/);
    expect(models("Translation").textContent).toMatch(/1fb-b.*2fb-a/);
    fireEvent.mouseDown(
      screen.getByRole("combobox", { name: "Translation provider" }),
    );
    fireEvent.click(screen.getByRole("option", { name: "gemini" }));
    expect(models("Translation").textContent).toMatch(/^1gem-1/);
    expect(models("Translation")).not.toHaveTextContent("fb-a");

    fireEvent.click(resetButton("Translation")!);
    expect(models("Translation").textContent).toMatch(/1main.*2fb-a.*3fb-b/);
    expect(screen.getByText("All inherited")).toBeInTheDocument();
  });

  it("keeps a series' own list under another provider", () => {
    render(
      <Harness
        inherited={{
          qaProvider: "openrouter",
          fallbackModels: { qaLlm: ["series-qa"] },
          fallbackModelsFromSeries: { qaLlm: true },
        }}
        initialValue={{ qaProvider: "gemini" }}
      />,
    );
    openTab(/Quality check/);
    expect(models("Text check")).toHaveTextContent("series-qa");
  });
});
