import { create } from "zustand";

// Manual edits are visible immediately to every tag view in this session.
export const useTagStore = create<{ version: number }>(() => ({ version: 0 }));

export async function tagMutation<T>(request: Promise<T>): Promise<T> {
  const result = await request;
  useTagStore.setState((state) => ({ version: state.version + 1 }));
  return result;
}
