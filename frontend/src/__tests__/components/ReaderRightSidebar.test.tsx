import { render, screen, fireEvent, within } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import ReaderRightSidebar from "../../components/ReaderRightSidebar";
import { regionIssue } from "../../utils/regionIssues";

describe("ReaderRightSidebar", () => {
  it("renders correctly with no selection", () => {
    render(
      <ReaderRightSidebar
        selectedItem={null}
        setSelectedItem={vi.fn()}
        activeLayerId={null}
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="none"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set()}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[]}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleRedoRegion={vi.fn()}
        handleSetElementVisibility={vi.fn()}
        isRedoingRegionOcr={false}
      />,
    );
    // No banner asking for a selection: the space goes to the tabs. Layers opens first, with
    // the page actions under the layer list.
    expect(
      screen.queryByText(/Select an OCR region or a text layer/),
    ).toBeNull();
    expect(screen.getByRole("tab", { name: "Layers" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.queryByRole("tab", { name: "Page" })).toBeNull();
    expect(screen.getByText("Export ZIP")).toBeInTheDocument();
    expect(screen.getByText("Redo OCR")).toBeInTheDocument();
  });

  it("renders correctly with layers and active layer", () => {
    const handleMoveLayer = vi.fn();
    const handleToggleLayerVisibility = vi.fn();
    const handleCloneLayer = vi.fn();
    const handleDeleteLayer = vi.fn();

    render(
      <ReaderRightSidebar
        selectedItem={null}
        setSelectedItem={vi.fn()}
        activeLayerId="l1"
        setActiveLayerId={vi.fn()}
        sortedLayers={[
          {
            layer: {
              id: "l1",
              type: "translation",
              visible: true,
              metadataJson: { layer_name: "Test TL Layer" },
            } as unknown as import("../../types").Layer,
            elements: [],
          },
          {
            layer: {
              id: "l2",
              type: "sfx",
              visible: false,
              targetLanguage: "en",
            } as unknown as import("../../types").Layer,
            elements: [
              { id: "e1" } as unknown as import("../../types").LayerElement,
            ],
          },
        ]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={handleMoveLayer}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={handleToggleLayerVisibility}
        handleCloneLayer={handleCloneLayer}
        handleDeleteLayer={handleDeleteLayer}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="none"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set()}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[]}
        isRedoingRegionOcr={false}
        handleRedoRegion={vi.fn()}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );
    expect(screen.getByText(/Test TL Layer/)).toBeInTheDocument();
    expect(screen.getByText(/SFX Layer/)).toBeInTheDocument();
    expect(screen.getByText(/1 elements/)).toBeInTheDocument();
  });

  it("offers a free shape switch and puts a bent outline back on the box", () => {
    const setFreeShapeCorners = vi.fn();
    const handleResetOutlineToBox = vi.fn();
    render(
      <ReaderRightSidebar
        selectedItem={{
          id: "e1",
          isLayerElement: true,
          text: "Hello World",
          x: 100,
          y: 100,
          maxWidth: 200,
          maxHeight: 100,
          rotation: 0,
          boxShape: "rectangular",
          // One corner pulled 40 px out: the outline is bent off the box.
          maskPolygon: JSON.stringify([
            [100, 100],
            [340, 100],
            [300, 200],
            [100, 200],
          ]),
          regionId: "r1",
          layerType: "translation",
        }}
        setSelectedItem={vi.fn()}
        activeLayerId="l1"
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="reshape"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={setFreeShapeCorners}
        handleResetOutlineToBox={handleResetOutlineToBox}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set(["e1"])}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[
          {
            id: "r1",
            x: 0,
            y: 0,
            w: 10,
            h: 10,
          } as unknown as import("../../types").OcrRegion,
        ]}
        isRedoingRegionOcr={false}
        handleRedoRegion={vi.fn()}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByLabelText("Free shape"));
    expect(setFreeShapeCorners).toHaveBeenCalledWith(true);
    fireEvent.click(screen.getByText("Reset outline to box"));
    expect(handleResetOutlineToBox).toHaveBeenCalledWith(
      expect.objectContaining({ id: "e1" }),
    );
  });

  it("tells an elliptical box's reshape that every drag bends the outline", () => {
    const setFreeShapeCorners = vi.fn();
    const handleResetOutlineToBox = vi.fn();
    render(
      <ReaderRightSidebar
        selectedItem={{
          id: "e1",
          isLayerElement: true,
          text: "Hello World",
          x: 100,
          y: 100,
          maxWidth: 200,
          maxHeight: 100,
          rotation: 0,
          boxShape: "elliptical",
          // One corner pulled 40 px out: the outline is bent off the box.
          maskPolygon: JSON.stringify([
            [100, 100],
            [340, 100],
            [300, 200],
            [100, 200],
          ]),
          regionId: "r1",
          layerType: "translation",
        }}
        setSelectedItem={vi.fn()}
        activeLayerId="l1"
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="reshape"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={setFreeShapeCorners}
        handleResetOutlineToBox={handleResetOutlineToBox}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set(["e1"])}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[
          {
            id: "r1",
            x: 0,
            y: 0,
            w: 10,
            h: 10,
          } as unknown as import("../../types").OcrRegion,
        ]}
        isRedoingRegionOcr={false}
        handleRedoRegion={vi.fn()}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );
    expect(
      screen.getByText(
        "Drag a vertex to bend the outline, or the top handle to rotate.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Free shape")).not.toBeInTheDocument();
  });

  it("renders selected element inspector and handles interactions", () => {
    const handleUpdateSelectedElement = vi.fn();
    const handleRedoRegion = vi.fn();
    const handleSaveElementChanges = vi.fn();
    const handleUndo = vi.fn();
    const handleEnterReshapeMode = vi.fn();
    const setInteractionMode = vi.fn();

    render(
      <ReaderRightSidebar
        selectedItem={{
          id: "e1",
          isLayerElement: true,
          text: "Hello World",
          x: 10,
          y: 20,
          maxWidth: 100,
          maxHeight: 200,
          regionId: "r1",
          layerType: "ocr",
        }}
        setSelectedItem={vi.fn()}
        activeLayerId="l1"
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="none"
        setInteractionMode={setInteractionMode}
        undoStack={[]}
        handleUndo={handleUndo}
        handleEnterReshapeMode={handleEnterReshapeMode}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={handleUpdateSelectedElement}
        dirtyElements={new Set(["e1"])}
        handleSaveElementChanges={handleSaveElementChanges}
        handleDeleteElement={vi.fn()}
        ocrRegions={[
          {
            id: "r1",
            x: 0,
            y: 0,
            w: 10,
            h: 10,
          } as unknown as import("../../types").OcrRegion,
        ]}
        isRedoingRegionOcr={false}
        handleRedoRegion={handleRedoRegion}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );
    expect(screen.getByText("Element Inspector")).toBeInTheDocument();
    expect(screen.getByDisplayValue("Hello World")).toBeInTheDocument();
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument();
  });

  it("renders with different interaction modes", () => {
    const mockElement = {
      id: "e1",
      isLayerElement: true,
      text: "Hello",
      x: 10,
      y: 10,
      maxWidth: 100,
      maxHeight: 100,
      regionId: "r1",
      layerType: "ocr",
    };
    const { rerender } = render(
      <ReaderRightSidebar
        selectedItem={mockElement}
        setSelectedItem={vi.fn()}
        activeLayerId={null}
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="drag"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set()}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[]}
        isRedoingRegionOcr={false}
        handleRedoRegion={vi.fn()}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );
    expect(screen.getByText(/Dragging…/i)).toBeInTheDocument();

    rerender(
      <ReaderRightSidebar
        selectedItem={mockElement}
        setSelectedItem={vi.fn()}
        activeLayerId={null}
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="reshape"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set()}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[]}
        isRedoingRegionOcr={false}
        handleRedoRegion={vi.fn()}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );
    expect(screen.getByText(/Reshaping…/i)).toBeInTheDocument();
  });

  it("handles interactions with layers and element inputs", () => {
    const mockHandleToggleLayerVisibility = vi.fn();
    const mockHandleCloneLayer = vi.fn();
    const mockHandleDeleteLayer = vi.fn();
    const mockHandleUpdateSelectedElement = vi.fn();
    const mockHandleSaveElementChanges = vi.fn();
    const mockElement = {
      id: "e1",
      isLayerElement: true,
      text: "Hello",
      x: 10,
      y: 10,
      maxWidth: 100,
      maxHeight: 100,
      regionId: "r1",
      layerType: "ocr",
    };

    const { getByRole, getAllByRole } = render(
      <ReaderRightSidebar
        selectedItem={mockElement}
        setSelectedItem={vi.fn()}
        activeLayerId="l1"
        setActiveLayerId={vi.fn()}
        sortedLayers={[
          {
            layer: {
              id: "l1",
              type: "translation",
              visible: true,
              metadataJson: { layer_name: "Test Layer" },
            } as unknown as import("../../types").Layer,
            elements: [],
          },
        ]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={mockHandleToggleLayerVisibility}
        handleCloneLayer={mockHandleCloneLayer}
        handleDeleteLayer={mockHandleDeleteLayer}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="none"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={mockHandleUpdateSelectedElement}
        dirtyElements={new Set()}
        handleSaveElementChanges={mockHandleSaveElementChanges}
        handleDeleteElement={vi.fn()}
        ocrRegions={[]}
        isRedoingRegionOcr={false}
        handleRedoRegion={vi.fn()}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleSetElementVisibility={vi.fn()}
      />,
    );

    // Test input changes
    const inputs = getAllByRole("spinbutton");
    // [0] = X, [1] = Y, [2] = Max Width, [3] = Max Height, [4] = Font Size
    fireEvent.change(inputs[0], { target: { value: "20" } });
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({ x: 20 });

    fireEvent.change(inputs[1], { target: { value: "30" } });
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({ y: 30 });

    fireEvent.change(inputs[2], { target: { value: "150" } });
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({
      maxWidth: 150,
    });

    fireEvent.change(inputs[3], { target: { value: "250" } });
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({
      maxHeight: 250,
    });

    if (inputs[4]) {
      fireEvent.change(inputs[4], { target: { value: "24" } });
      expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({
        size: 24,
        autoSize: false,
      });
    }

    // Test checkboxes
    const autoSizeCheck = getByRole("checkbox", {
      name: /Auto-size text to fit bubble/i,
    });
    fireEvent.click(autoSizeCheck);
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({
      autoSize: true,
    });

    const visibleCheck = getByRole("checkbox", { name: /Visible/i });
    fireEvent.click(visibleCheck);
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({
      visible: true,
    });

    const wrapCheck = getByRole("checkbox", { name: /Clean background mask/i });
    fireEvent.click(wrapCheck);
    expect(mockHandleUpdateSelectedElement).toHaveBeenCalledWith({
      wordWrap: true,
    });

    // Test buttons
    const saveBtn = getByRole("button", { name: /Save/i });
    fireEvent.click(saveBtn);
    expect(mockHandleSaveElementChanges).toHaveBeenCalledWith(mockElement);
  });

  it("associates every inspector field caption with its control", () => {
    // These captions used to be bare <label> siblings with no htmlFor, so they named
    // nothing: the number boxes and dropdowns below reached assistive technology
    // unlabelled. getByLabelText resolves htmlFor/id, aria-labelledby and labelId
    // alike, so it fails on a caption that only *looks* like a label.
    render(
      <ReaderRightSidebar
        selectedItem={{
          id: "e1",
          isLayerElement: true,
          text: "Hello",
          x: 10,
          y: 20,
          maxWidth: 100,
          maxHeight: 200,
          rotation: 45,
        }}
        setSelectedItem={vi.fn()}
        activeLayerId={null}
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="none"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set()}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[]}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleRedoRegion={vi.fn()}
        handleSetElementVisibility={vi.fn()}
        isRedoingRegionOcr={false}
      />,
    );

    // Text fields — associated by htmlFor/id.
    expect(screen.getByLabelText("Text Content")).toHaveValue("Hello");
    expect(screen.getByLabelText("X Position")).toHaveValue(10);
    expect(screen.getByLabelText("Y Position")).toHaveValue(20);
    expect(screen.getByLabelText("Max Width")).toHaveValue(100);
    expect(screen.getByLabelText("Max Height")).toHaveValue(200);
    expect(screen.getByLabelText("Font Size (pt)")).toBeInTheDocument();

    // Selects are not labelable elements, so these ride on labelId -> aria-labelledby.
    for (const caption of [
      "Font Family",
      "Font Weight",
      "Font Style",
      "Box Shape",
    ]) {
      expect(screen.getByLabelText(caption)).toBeInTheDocument();
    }

    // The slider carries the live value in its caption, hence the regex.
    expect(screen.getByLabelText(/^Rotation \(45°\)$/)).toHaveAttribute(
      "type",
      "range",
    );
  });

  it("renders correctly when selectedItem is an OCR region", () => {
    const mockRegion = {
      id: "r1",
      text: "Original OCR Text",
      translation: "Translated OCR Text",
      confidence: 0.95,
      detectedLanguage: "ja",
      x: 10,
      y: 20,
      width: 100,
      height: 50,
      readingOrder: 1,
    } as unknown as import("../../types").OcrRegion;

    const mockHandleRedoRegion = vi.fn();

    render(
      <ReaderRightSidebar
        selectedItem={{
          type: "ocrRegion",
          data: mockRegion,
          regions: [mockRegion],
        }}
        setSelectedItem={vi.fn()}
        activeLayerId={null}
        setActiveLayerId={vi.fn()}
        sortedLayers={[]}
        layers={[]}
        manuallyShownOcrLayers={new Set()}
        cleanScanlationView={false}
        handleMoveLayer={vi.fn()}
        handleCreateTranslationLayer={vi.fn()}
        handleCreateSfxLayer={vi.fn()}
        handleToggleLayerVisibility={vi.fn()}
        handleCloneLayer={vi.fn()}
        handleDeleteLayer={vi.fn()}
        handleAddNewElement={vi.fn()}
        handleLaunchEyeDropper={vi.fn()}
        handleRedoPageOcr={vi.fn()}
        isRedoingPageOcr={false}
        handleRedoPageTranslation={vi.fn()}
        isRedoingPageTranslation={false}
        handleExportPng={vi.fn()}
        handleExportZip={vi.fn()}
        interactionMode="none"
        setInteractionMode={vi.fn()}
        undoStack={[]}
        handleUndo={vi.fn()}
        handleEnterReshapeMode={vi.fn()}
        freeShapeCorners={false}
        setFreeShapeCorners={vi.fn()}
        handleResetOutlineToBox={vi.fn()}
        handleUpdateSelectedElement={vi.fn()}
        dirtyElements={new Set()}
        handleSaveElementChanges={vi.fn()}
        handleDeleteElement={vi.fn()}
        ocrRegions={[mockRegion]}
        isRedoingRegionTl={false}
        issues={[]}
        onSelectIssue={vi.fn()}
        onStepIssue={vi.fn()}
        handleRegionAction={vi.fn()}
        handleSaveIssueTranslation={vi.fn()}
        handleSaveSourceText={vi.fn()}
        mergeMode={false}
        mergeSelection={[]}
        mergePreview={null}
        onToggleMergeMode={vi.fn()}
        onToggleMergeRegion={vi.fn()}
        onConfirmMerge={vi.fn()}
        isMerging={false}
        isReviewingRegion={false}
        handleRedoRegion={mockHandleRedoRegion}
        handleSetElementVisibility={vi.fn()}
        isRedoingRegionOcr={false}
      />,
    );

    expect(screen.getByText("Original OCR Text")).toBeInTheDocument();
  });

  // AUDIT-F15. The `visible` toggle lives on the *selected* element's inspector, and selecting
  // means clicking the element on the canvas — which a hidden element cannot be. Hiding was a
  // one-way door. The layer panel lists elements now, and the list is reachable either way.
  describe("reaching a hidden element (AUDIT-F15)", () => {
    const hiddenElement = {
      id: "e-hidden",
      text: "you can still find me",
      layerId: "l1",
      visible: false,
    } as unknown as import("../../types").LayerElement;

    const shownElement = {
      id: "e-shown",
      text: "visible one",
      layerId: "l1",
      visible: true,
    } as unknown as import("../../types").LayerElement;

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const renderSidebar = (over: Record<string, any> = {}) => {
      const props = {
        selectedItem: null,
        setSelectedItem: vi.fn(),
        activeLayerId: "l1",
        setActiveLayerId: vi.fn(),
        sortedLayers: [
          {
            layer: {
              id: "l1",
              type: "translation",
              visible: true,
              metadataJson: { layer_name: "Test TL Layer" },
            } as unknown as import("../../types").Layer,
            elements: [shownElement, hiddenElement],
          },
        ],
        layers: [],
        manuallyShownOcrLayers: new Set<string>(),
        cleanScanlationView: false,
        handleMoveLayer: vi.fn(),
        handleCreateTranslationLayer: vi.fn(),
        handleCreateSfxLayer: vi.fn(),
        handleToggleLayerVisibility: vi.fn(),
        handleCloneLayer: vi.fn(),
        handleDeleteLayer: vi.fn(),
        handleAddNewElement: vi.fn(),
        handleLaunchEyeDropper: vi.fn(),
        handleRedoPageOcr: vi.fn(),
        isRedoingPageOcr: false,
        handleRedoPageTranslation: vi.fn(),
        isRedoingPageTranslation: false,
        handleExportPng: vi.fn(),
        handleExportZip: vi.fn(),
        interactionMode: "none",
        setInteractionMode: vi.fn(),
        undoStack: [],
        handleUndo: vi.fn(),
        handleEnterReshapeMode: vi.fn(),
        freeShapeCorners: false,
        setFreeShapeCorners: vi.fn(),
        handleResetOutlineToBox: vi.fn(),
        handleUpdateSelectedElement: vi.fn(),
        dirtyElements: new Set<string>(),
        handleSaveElementChanges: vi.fn(),
        handleSetElementVisibility: vi.fn(),
        handleDeleteElement: vi.fn(),
        ocrRegions: [],
        isRedoingRegionOcr: false,
        handleRedoRegion: vi.fn(),
        isRedoingRegionTl: false,
        issues: [],
        onSelectIssue: vi.fn(),
        onStepIssue: vi.fn(),
        handleRegionAction: vi.fn(),
        handleSaveIssueTranslation: vi.fn(),
        handleSaveSourceText: vi.fn(),
        isReviewingRegion: false,
        mergeMode: false,
        mergeSelection: [],
        mergePreview: null,
        onToggleMergeMode: vi.fn(),
        onToggleMergeRegion: vi.fn(),
        onConfirmMerge: vi.fn(),
        isMerging: false,
        ...over,
      };
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      render(<ReaderRightSidebar {...(props as any)} />);
      return props;
    };

    it("folds a group's layers under one row, and its menus send F3's actions", () => {
      const L = (id: string, zOrder: number, over: object = {}) => ({
        layer: {
          id,
          type: "translation",
          visible: true,
          zOrder,
          createdAt: "2026-10-07T00:00:00Z",
          ...over,
        } as unknown as import("../../types").Layer,
        elements: [],
      });
      const actions = {
        addLayer: vi.fn(),
        renameLayer: vi.fn(),
        setLayerGroup: vi.fn(),
        groupLayers: vi.fn(),
        mergeLayers: vi.fn(),
        deleteHiddenTexts: vi.fn(),
        ungroup: vi.fn(),
      };
      renderSidebar({
        ...actions,
        activeLayerId: null,
        sortedLayers: [
          L("base", 1, { metadataJson: { merge_hidden: ["x", "y"] } }),
          L("old", 2, { parentId: "g", visible: false }),
          L("retry", 3, { parentId: "g" }),
          L("g", 4, { type: "group", metadataJson: { layer_name: "Re-runs" } }),
          L("top", 5, { metadataJson: { layer_name: "Top TL" } }),
        ],
      });

      // Folded: the group row says what it holds; its layers are out of the way.
      expect(screen.getByText("Re-runs")).toBeInTheDocument();
      expect(screen.getByText(/2 layers/)).toBeInTheDocument();
      expect(
        screen.queryAllByRole("button", { name: "Layer actions" }),
      ).toHaveLength(2);
      fireEvent.click(screen.getByRole("button", { name: "Unfold group" }));
      expect(
        screen.getAllByRole("button", { name: "Layer actions" }),
      ).toHaveLength(4);
      expect(screen.getByText(/layer hidden/)).toBeInTheDocument();

      // Merge visible text layers: base, retry and top (old is hidden).
      fireEvent.click(screen.getByRole("button", { name: "Merge" }));
      fireEvent.click(screen.getByText(/Merge visible text layers \(3\)/));
      expect(actions.mergeLayers).toHaveBeenCalledWith([
        "base",
        "retry",
        "top",
      ]);

      // Merge down from the top layer is refused: retry, shown, sits between it and base, and
      // the merge would move top's text under it.
      const rowMenus = screen.getAllByRole("button", { name: "Layer actions" });
      fireEvent.click(rowMenus[0]);
      expect(
        screen.getByText("Merge down").closest('[role="menuitem"]'),
      ).toHaveAttribute("aria-disabled", "true");
      fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });

      // The merge's hidden lower texts can be deleted from the merged layer's row.
      expect(
        screen.getByText(/2 lower texts hidden by a merge/),
      ).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Delete them" }));
      expect(actions.deleteHiddenTexts).toHaveBeenCalledWith("base");

      // Ungroup keeps the layers.
      fireEvent.click(screen.getByRole("button", { name: "Group actions" }));
      fireEvent.click(screen.getByText(/Ungroup/));
      expect(actions.ungroup).toHaveBeenCalledWith("g");
    });

    it("offers layer Undo and Redo from the server's history, and says why one is refused (F4)", () => {
      const undoLayerAction = vi.fn();
      const redoLayerAction = vi.fn();
      const refreshLayerHistory = vi.fn();
      renderSidebar({
        renameLayer: vi.fn(),
        mergeLayers: vi.fn(),
        undoLayerAction,
        redoLayerAction,
        refreshLayerHistory,
        layerHistory: {
          undo: {
            id: "a",
            kind: "merge",
            label: "merge 3 layers",
            createdAt: "2026-10-08T00:00:00Z",
            blocked: null,
          },
          redo: {
            id: "b",
            kind: "rename",
            label: "rename a layer",
            createdAt: "2026-10-08T00:00:00Z",
            blocked: "Translation (EN) changed since",
          },
          undoCount: 1,
          redoCount: 1,
          depth: 20,
        },
      });
      const undo = screen.getByRole("button", { name: "Undo layer action" });
      const redo = screen.getByRole("button", { name: "Redo layer action" });
      expect(undo).toBeEnabled();
      expect(undo.parentElement).toHaveAttribute(
        "title",
        "Undo merge 3 layers",
      );
      expect(redo).toBeDisabled();
      expect(redo.parentElement).toHaveAttribute(
        "title",
        'Can\'t redo "rename a layer": Translation (EN) changed since',
      );
      fireEvent.click(undo);
      expect(undoLayerAction).toHaveBeenCalledTimes(1);
      // Hovering re-reads the history, so a reason is current when it is read.
      fireEvent.mouseEnter(screen.getByTestId("layer-history"));
      expect(refreshLayerHistory).toHaveBeenCalled();
    });

    it("says how many of a layer's elements are hidden", () => {
      renderSidebar();
      expect(screen.getByText(/1 hidden/)).toBeInTheDocument();
    });

    it("lists a hidden element once the layer is expanded, and can select it", () => {
      const props = renderSidebar();
      // Collapsed: the canvas is the only handle, which is the bug.
      expect(
        screen.queryByText("you can still find me"),
      ).not.toBeInTheDocument();

      fireEvent.click(screen.getByText(/2 elements/));

      const row = screen.getByText("you can still find me");
      expect(row).toBeInTheDocument();
      fireEvent.click(row);
      expect(props.setSelectedItem).toHaveBeenCalledWith(
        expect.objectContaining({ id: "e-hidden", isLayerElement: true }),
      );
    });

    it("shows a hidden element again from the list", () => {
      const props = renderSidebar();
      fireEvent.click(screen.getByText(/2 elements/));

      fireEvent.click(screen.getByLabelText("Show element"));
      expect(props.handleSetElementVisibility).toHaveBeenCalledWith(
        expect.objectContaining({ id: "e-hidden" }),
        true,
      );
    });

    // AUDIT-F25. `visible` is nullable in the database and `Option<bool>` in the model, so a null
    // reaches the sidebar. The canvas, the hidden-count and the worker's renderer all treat a null
    // as hidden; this row alone read `!== false` and called it visible, so the first click on an
    // already-invisible element wrote `false` and appeared to do nothing.
    describe("a null `visible` is hidden, the same as everywhere else", () => {
      const nullElement = {
        id: "e-null",
        text: "never had a flag",
        layerId: "l1",
        visible: null,
      } as unknown as import("../../types").LayerElement;

      const renderWithNull = () =>
        renderSidebar({
          sortedLayers: [
            {
              layer: {
                id: "l1",
                type: "translation",
                visible: true,
                metadataJson: { layer_name: "Test TL Layer" },
              } as unknown as import("../../types").Layer,
              elements: [nullElement],
            },
          ],
        });

      it("counts it among the layer's hidden elements", () => {
        renderWithNull();
        expect(screen.getByText(/1 hidden/)).toBeInTheDocument();
      });

      it("offers to show it, not to hide it", () => {
        renderWithNull();
        fireEvent.click(screen.getByText(/1 element/));
        expect(screen.getByLabelText("Show element")).toBeInTheDocument();
        expect(screen.queryByLabelText("Hide element")).not.toBeInTheDocument();
      });

      it("makes the first click restore the element", () => {
        const props = renderWithNull();
        fireEvent.click(screen.getByText(/1 element/));

        fireEvent.click(screen.getByLabelText("Show element"));
        expect(props.handleSetElementVisibility).toHaveBeenCalledWith(
          expect.objectContaining({ id: "e-null" }),
          true,
        );
      });
    });
  });

  // The three retry variants under "More retry options".
  //
  // "Redo TL" sends the page's context on the pinned model; these are the other corners of the
  // same two choices. They exist to be measured: clicking "No context" on a region a model
  // declined is the cheapest test of whether the breadth of the prompt is what it objected to.
  describe("more retry options", () => {
    const region = {
      id: "r1",
      text: "\u3042\u3044\u3046",
      translatedText: "",
    } as unknown as import("../../types").OcrRegion;

    const selected = {
      id: "e1",
      isLayerElement: true,
      text: "",
      x: 10,
      y: 10,
      maxWidth: 100,
      maxHeight: 100,
      regionId: "r1",
      layerType: "translation",
    };

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const renderWithRegion = (over: Record<string, any> = {}) => {
      const handleRedoRegion = vi.fn();
      render(
        <ReaderRightSidebar
          {...({
            selectedItem: selected,
            setSelectedItem: vi.fn(),
            activeLayerId: "l1",
            setActiveLayerId: vi.fn(),
            sortedLayers: [],
            layers: [],
            manuallyShownOcrLayers: new Set<string>(),
            cleanScanlationView: false,
            handleMoveLayer: vi.fn(),
            handleCreateTranslationLayer: vi.fn(),
            handleCreateSfxLayer: vi.fn(),
            handleToggleLayerVisibility: vi.fn(),
            handleCloneLayer: vi.fn(),
            handleDeleteLayer: vi.fn(),
            handleAddNewElement: vi.fn(),
            handleLaunchEyeDropper: vi.fn(),
            handleRedoPageOcr: vi.fn(),
            isRedoingPageOcr: false,
            handleRedoPageTranslation: vi.fn(),
            isRedoingPageTranslation: false,
            handleExportPng: vi.fn(),
            handleExportZip: vi.fn(),
            interactionMode: "none",
            setInteractionMode: vi.fn(),
            undoStack: [],
            handleUndo: vi.fn(),
            handleEnterReshapeMode: vi.fn(),
            freeShapeCorners: false,
            setFreeShapeCorners: vi.fn(),
            handleResetOutlineToBox: vi.fn(),
            handleUpdateSelectedElement: vi.fn(),
            dirtyElements: new Set<string>(),
            handleSaveElementChanges: vi.fn(),
            handleSetElementVisibility: vi.fn(),
            handleDeleteElement: vi.fn(),
            ocrRegions: [region],
            isRedoingRegionOcr: false,
            handleRedoRegion,
            isRedoingRegionTl: false,
            issues: [],
            onSelectIssue: vi.fn(),
            onStepIssue: vi.fn(),
            handleRegionAction: vi.fn(),
            handleSaveIssueTranslation: vi.fn(),
            handleSaveSourceText: vi.fn(),
            isReviewingRegion: false,
            mergeMode: false,
            mergeSelection: [],
            mergePreview: null,
            onToggleMergeMode: vi.fn(),
            onToggleMergeRegion: vi.fn(),
            onConfirmMerge: vi.fn(),
            isMerging: false,
            refusalModels: ["alt-model"],
            primaryTlModel: "primary-model",
            ...over,
            // eslint-disable-next-line @typescript-eslint/no-explicit-any
          } as any)}
        />,
      );
      return handleRedoRegion;
    };

    const toggle = () =>
      screen.queryByRole("button", { name: "More retry options" });
    const expand = () => {
      fireEvent.click(toggle()!);
    };

    it("stays collapsed, so the common case is still two buttons", () => {
      renderWithRegion();
      expect(screen.queryByText("No context")).not.toBeInTheDocument();
      expect(toggle()).toHaveAttribute("aria-expanded", "false");
    });

    it("sends each variant's own pair of flags", () => {
      const handleRedoRegion = renderWithRegion();
      expand();

      fireEvent.click(screen.getByText("No context"));
      expect(handleRedoRegion).toHaveBeenLastCalledWith(region, "translation", {
        bareContext: true,
      });

      fireEvent.click(screen.getByText("Fallback model"));
      expect(handleRedoRegion).toHaveBeenLastCalledWith(region, "translation", {
        startAtFallback: true,
      });

      fireEvent.click(screen.getByText("No context + fallback"));
      expect(handleRedoRegion).toHaveBeenLastCalledWith(region, "translation", {
        bareContext: true,
        startAtFallback: true,
      });
    });

    it("passes the region from ocrRegions, not the selected element", () => {
      // The element carries the rendered text; the worker needs the region's source text. Sending
      // the element would ask the model to translate its own last answer.
      const handleRedoRegion = renderWithRegion();
      expand();
      fireEvent.click(screen.getByText("No context"));
      const [sent] = handleRedoRegion.mock.calls[0];
      expect(sent).toBe(region);
      expect(sent.id).toBe("r1");
    });

    it("disables the two fallback variants when the chapter has fallbacks off", () => {
      // The switch is the user's; a retry button must not quietly override it.
      renderWithRegion({ useFallbackModels: false });
      expand();
      expect(
        screen.getByText("No context").closest("button"),
      ).not.toBeDisabled();
      expect(
        screen.getByText("Fallback model").closest("button"),
      ).toBeDisabled();
      expect(
        screen.getByText("No context + fallback").closest("button"),
      ).toBeDisabled();
    });

    it("says why a fallback variant is disabled, as visible text", () => {
      // A disabled button takes no focus and no hover on touch, so a title is not enough.
      renderWithRegion({ useFallbackModels: false });
      expand();
      expect(
        screen.getByText(/Use Fallback Models is off for this chapter/),
      ).toBeVisible();
      expect(
        screen.getByText("Fallback model").closest("button"),
      ).toHaveAttribute("aria-describedby");
    });

    it("tells an empty or primary-only list apart from fallbacks off", () => {
      const handleRedoRegion = renderWithRegion({
        refusalModels: ["primary-model"],
      });
      expand();
      expect(
        screen.getByText(/No distinct fallback model is configured/),
      ).toBeVisible();
      const button = screen.getByText("Fallback model").closest("button")!;
      expect(button).toBeDisabled();
      fireEvent.click(button);
      expect(handleRedoRegion).not.toHaveBeenCalled();
    });

    it("explains a provider block on the region", () => {
      renderWithRegion({
        ocrRegions: [
          { ...region, translationFailureReason: "provider_blocked" },
        ],
      });
      expand();
      expect(
        screen.getByText(/The provider blocked this request/),
      ).toBeVisible();
      expect(
        screen.getByText("No context + fallback").closest("button"),
      ).toBeDisabled();
    });

    it("disables every variant while a region retry is already running", () => {
      renderWithRegion({ isRedoingRegionTl: true });
      expand();
      for (const label of [
        "No context",
        "Fallback model",
        "No context + fallback",
      ]) {
        expect(screen.getByText(label).closest("button")).toBeDisabled();
      }
    });

    describe("on a declined region with no translation element", () => {
      const declined = {
        ...region,
        id: "r2",
        bubbleReadingOrder: 2,
        translationFailed: true,
        translationFailureReason: "refused",
        translationRefusalDetail: "a made-up reason",
      } as unknown as import("../../types").OcrRegion;
      const neighbour = {
        ...region,
        id: "r3",
        bubbleReadingOrder: 3,
      } as unknown as import("../../types").OcrRegion;
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const renderRegionInspector = (over: Record<string, any> = {}) => {
        const handleRegionAction = vi.fn();
        const issue = regionIssue(declined, undefined, false)!;
        const handleRedoRegion = renderWithRegion({
          selectedItem: {
            id: "conv",
            isLayerElement: false,
            isConversation: true,
            regions: [neighbour, declined],
            bboxX: 0,
            bboxY: 0,
            bboxW: 10,
            bboxH: 10,
          },
          ocrRegions: [neighbour, declined],
          issues: [issue],
          handleRegionAction,
          ...over,
        });
        return { handleRedoRegion, handleRegionAction };
      };

      it("shows the reason and both retries without opening anything", () => {
        const { handleRegionAction } = renderRegionInspector();
        expect(
          screen.getByText(/Model declined this region/),
        ).toBeInTheDocument();
        expect(screen.getByText("a made-up reason").tagName).toBe("Q");
        expect(
          screen.getByRole("button", { name: "Redo translation" }),
        ).toBeEnabled();
        const another = screen.getByRole("button", {
          name: "Try another model",
        });
        expect(another).toBeEnabled();
        fireEvent.click(another);
        expect(handleRegionAction).toHaveBeenCalledWith(
          declined,
          "try-another-model",
          undefined,
        );
        // The manual fixes stay without a translation element.
        for (const name of ["Type translation", "Type source text", "Redo OCR"])
          expect(screen.getByRole("button", { name })).toBeEnabled();
      });

      it("does not draw the fallback-only action twice, and binds the rest to the declined region", () => {
        const { handleRedoRegion } = renderRegionInspector();
        fireEvent.click(
          screen.getByRole("button", { name: "More retry options for #2" }),
        );
        const group = screen.getByRole("group", {
          name: "More retry options for #2",
        });
        expect(within(group).queryByText("Fallback model")).toBeNull();
        fireEvent.click(within(group).getByText("No context + fallback"));
        expect(handleRedoRegion).toHaveBeenLastCalledWith(
          declined,
          "translation",
          { bareContext: true, startAtFallback: true },
        );
        // The ordinary neighbour has its own disclosure, holding the fallback-only action.
        fireEvent.click(
          screen.getByRole("button", { name: "More retry options for #3" }),
        );
        const other = screen.getByRole("group", {
          name: "More retry options for #3",
        });
        fireEvent.click(within(other).getByText("Fallback model"));
        expect(handleRedoRegion).toHaveBeenLastCalledWith(
          neighbour,
          "translation",
          { startAtFallback: true },
        );
      });

      it("disables Try another model with its reason in words", () => {
        const { handleRegionAction } = renderRegionInspector({
          useFallbackModels: false,
        });
        const another = screen.getByRole("button", {
          name: "Try another model",
        });
        expect(another).toBeDisabled();
        fireEvent.click(another);
        expect(handleRegionAction).not.toHaveBeenCalled();
        expect(
          screen.getByText(/Try another model is unavailable: Use Fallback/),
        ).toBeVisible();
      });

      it("says which operation is running on which region", () => {
        renderRegionInspector({
          pendingRedos: [
            {
              key: "k",
              regionId: "r2",
              type: "translation",
              options: { startAtFallback: true },
            },
          ],
          isRedoingRegionTl: true,
        });
        expect(
          screen.getByText("Redoing translation with another model on #2…"),
        ).toBeInTheDocument();
      });
    });

    it("offers nothing for a selection that is not a region", () => {
      renderWithRegion({ selectedItem: { ...selected, regionId: undefined } });
      expect(toggle()).not.toBeInTheDocument();
    });
  });
});
