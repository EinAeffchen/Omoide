import { Tag } from "../types";
import { apiFetch } from "./api";
import { tagMutation } from "../stores/useTagStore";

export const createTag = async (name: string): Promise<Tag> =>
  tagMutation(
    apiFetch<Tag>("/api/tags/", {
      method: "POST",
      body: { name },
      errorMessage: "Failed to create tag",
    })
  );

export const assignTag = async (
  ownerType: "media" | "person",
  ownerId: number,
  tagId: number
) =>
  tagMutation(
    apiFetch<void>(`/api/tags/${ownerType}/${ownerId}/${tagId}`, {
      method: "POST",
      errorMessage: "Failed to assign tag",
    })
  );
