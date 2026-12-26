// Serial workflows keep their original array editor. Graphs always retain
// their version so editing cannot silently change dependency semantics.
type Steps<T> = { version?: 1 | 2; steps: T[] };

export function formatWorkflowSteps<T>({ version, steps }: Steps<T>): string {
  return JSON.stringify(version === 2 ? { version, steps } : steps, null, 2);
}

export function parseWorkflowSteps<T>(source: string): Steps<T> {
  const value = JSON.parse(source);
  if (Array.isArray(value)) return { steps: value };
  if (value?.version !== 2 || !Array.isArray(value.steps)
      || Object.keys(value).some((key) => key !== "version" && key !== "steps")) {
    throw new Error("workflow_step_invalid");
  }
  return { version: 2, steps: value.steps };
}
