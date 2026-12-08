import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DagResourcesDto } from "@/lib/bindings";

import { DagResources } from "./dag-resources";

const resources: DagResourcesDto = {
  datasets: [
    {
      nodeId: "extract",
      name: "orders",
      role: "output",
      datasetRef: {
        kind: "extractionBatch",
        connectionId: "connection-1",
        resource: "public.orders",
        extractionId: "extraction-1",
      },
    },
    {
      nodeId: "transform",
      name: "summary",
      role: "output",
      datasetRef: null,
    },
  ],
  scripts: [
    {
      nodeId: "transform",
      name: "summarize-orders",
      language: "python",
      code: "print('summary')",
      path: null,
    },
  ],
  connections: [
    {
      nodeId: "extract",
      role: "source",
      connectionId: "connection-1",
      resource: "public.orders",
    },
  ],
};

function renderResources(selectedNodeId: string | null = null) {
  const onOpenScript = vi.fn();
  const onPreviewDataset = vi.fn();
  render(
    <LocaleProvider locale="english">
      <DagResources
        resources={resources}
        selectedNodeId={selectedNodeId}
        onOpenScript={onOpenScript}
        onPreviewDataset={onPreviewDataset}
      />
    </LocaleProvider>,
  );
  return { onOpenScript, onPreviewDataset };
}

describe("DagResources", () => {
  it("opens scripts and materialized datasets without enabling pending outputs", async () => {
    const { onOpenScript, onPreviewDataset } = renderResources();

    await userEvent.click(screen.getByRole("button", { name: /summarize-orders/ }));
    expect(onOpenScript).toHaveBeenCalledWith(resources.scripts[0]);

    await userEvent.click(screen.getByRole("button", { name: /^ordersOutputextract$/ }));
    expect(onPreviewDataset).toHaveBeenCalledWith(resources.datasets[0].datasetRef);
    expect(screen.getByRole("button", { name: /summary/ })).toBeDisabled();
    expect(screen.getByText("public.orders")).toBeInTheDocument();
  });

  it("filters all resource groups by the selected DAG node", () => {
    renderResources("transform");

    expect(screen.getByRole("button", { name: /summarize-orders/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /summary/ })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^ordersOutput/ })).not.toBeInTheDocument();
    expect(screen.queryByText("public.orders")).not.toBeInTheDocument();
  });
});
