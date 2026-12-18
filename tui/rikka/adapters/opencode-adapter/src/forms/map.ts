import type { FormField, FormInfo } from "@opencode/client";
import type { UiField, UiOption } from "../protocol/index.js";
import type { FormValue, MappedForm, MappedFormField } from "./types.js";

function isHidden(field: FormField): boolean {
  return "hidden" in field && field.hidden === true;
}

function isRequired(field: FormField): boolean {
  return "required" in field && field.required === true;
}

function uiOptions(options: readonly { value: string; label: string; description?: string }[]): UiOption[] {
  return options.map((option) => ({
    id: option.value,
    label: option.label,
    ...(option.description === undefined ? {} : { description: option.description }),
    destructive: false,
  }));
}

function description(field: FormField): { description?: string } {
  return "description" in field && field.description !== undefined ? { description: field.description } : {};
}

export function mapForm(form: FormInfo): MappedForm {
  const fields: MappedFormField[] = [];
  const hidden: Record<string, FormValue> = {};

  for (const field of form.fields) {
    if (isHidden(field)) {
      const value = hiddenDefault(field);
      if (value !== undefined) hidden[field.key] = value;
      continue;
    }

    switch (field.type) {
      case "string": {
        const options = field.options ?? [];
        if (options.length > 0) {
          const ui: UiField = {
            id: field.key,
            label: field.title ?? field.key,
            kind: "select",
            required: field.required ?? false,
            options: uiOptions(options),
            ...description(field),
            ...(field.placeholder === undefined ? {} : { placeholder: field.placeholder }),
            ...(field.maxLength === undefined ? {} : { max_len: field.maxLength }),
            ...(field.default === undefined ? {} : { default: field.default }),
            ...(field.custom ? { custom: true } : {}),
          };
          fields.push({ source: field, ui, mode: "direct" });
        } else {
          fields.push({
            source: field,
            ui: {
              id: field.key,
              label: field.title ?? field.key,
              kind: "text",
              required: field.required ?? false,
              ...(field.default === undefined ? {} : { default: field.default }),
              ...(field.placeholder === undefined ? {} : { placeholder: field.placeholder }),
              ...description(field),
              ...(field.maxLength === undefined ? {} : { max_len: field.maxLength }),
            },
            mode: "direct",
          });
        }
        break;
      }

      case "number":
      case "integer": {
        fields.push({
          source: field,
          ui: {
            id: field.key,
            label: field.title ?? field.key,
            kind: "text",
            required: field.required ?? false,
            ...(field.default === undefined ? {} : { default: String(field.default) }),
            ...description(field),
            max_len: 64,
          },
          mode: "number",
        });
        break;
      }

      case "boolean": {
        fields.push({
          source: field,
          ui: {
            id: field.key,
            label: field.title ?? field.key,
            kind: "bool",
            required: field.required ?? false,
            ...(field.default === undefined ? {} : { default: field.default }),
            ...description(field),
          },
          mode: "direct",
        });
        break;
      }

      case "multiselect": {
        fields.push({
          source: field,
          ui: {
            id: field.key,
            label: field.title ?? field.key,
            kind: "select",
            required: field.required ?? false,
            options: uiOptions(field.options),
            multiple: true,
            ...(field.custom ? { custom: true } : {}),
            ...(field.default === undefined ? {} : { default: field.default }),
            ...description(field),
          },
          mode: "direct",
        });
        break;
      }

      case "external": {
        fields.push({
          source: field,
          ui: {
            id: `${field.key}::external`,
            label: `${field.title ?? "外部步骤"}：${field.url}`,
            kind: "bool",
            required: isRequired(field),
            ...description(field),
          },
          mode: "external",
        });
        break;
      }
    }
  }

  return {
    id: form.id,
    session: form.sessionID,
    request: {
      id: form.id,
      kind: "form",
      title: form.title,
      body: "",
      options: [],
      custom: false,
      fields: fields.map((field) => field.ui),
    },
    fields,
    hidden,
  };
}

function hiddenDefault(field: FormField): FormValue | undefined {
  switch (field.type) {
    case "string":
      return field.default;
    case "number":
    case "integer":
      return field.default;
    case "boolean":
      return field.default;
    case "multiselect":
      return field.default;
    case "external":
      return undefined;
  }
}
