import { apiFetch } from "./api";
import { tagMutation } from "../stores/useTagStore";

export const removeTagFromMedia = async (mediaId: number, tagId: number) =>
  tagMutation(
    apiFetch<void>(`/api/tags/media/${mediaId}/${tagId}`, {
      method: "DELETE",
      errorMessage: "Failed to remove tag from media",
    })
  );

export const removeTagFromPerson = async (personId: number, tagId: number) =>
  tagMutation(
    apiFetch<void>(`/api/tags/person/${personId}/${tagId}`, {
      method: "DELETE",
      errorMessage: "Failed to remove tag from person",
    })
  );

export const deleteTag = async (tagId: number) =>
  tagMutation(
    apiFetch<void>(`/api/tags/${tagId}`, {
      method: "DELETE",
      errorMessage: "Failed to delete tag",
    })
  );
