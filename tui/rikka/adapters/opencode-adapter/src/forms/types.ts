import type { FormField } from "@opencode/client";
import type { UiField, UiRequest } from "../protocol/index.js";

export type FormValue = string | number | boolean | string[];

export class FormAnswerError extends Error {}

export type FieldMode = "direct" | "number" | "external";

export interface MappedFormField {
  source: FormField;
  ui: UiField;
  mode: FieldMode;
}

export interface MappedForm {
  id: string;
  session: string;
  request: UiRequest;
  fields: MappedFormField[];
  hidden: Record<string, FormValue>;
}
