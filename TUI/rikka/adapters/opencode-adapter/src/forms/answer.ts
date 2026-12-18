import type { FormField } from "@opencode/client";
import { FormAnswerError, type FormValue, type MappedForm, type MappedFormField } from "./types.js";

export function buildFormAnswer(
  mapped: MappedForm,
  value: unknown,
): Record<string, FormValue> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new FormAnswerError("answer is not an object");
  }
  const raw = value as Record<string, unknown>;
  const answer: Record<string, FormValue> = { ...mapped.hidden };
  const conditionAnswer = buildConditionAnswer(mapped, raw);

  for (const field of mapped.fields) {
    if (!isActive(field.source, conditionAnswer)) continue;

    switch (field.mode) {
      case "direct": {
        const fieldValue = raw[field.ui.id];
        if (fieldValue === undefined) {
          if (field.ui.required) throw new FormAnswerError(`缺少字段 ${field.ui.label}`);
          continue;
        }
        if (field.source.type === "string") {
          if (typeof fieldValue !== "string") throw new FormAnswerError(`字段 ${field.ui.label} 需要字符串`);
          validateString(field.source, fieldValue);
          answer[field.source.key] = fieldValue;
        } else if (field.source.type === "boolean") {
          if (typeof fieldValue !== "boolean") throw new FormAnswerError(`字段 ${field.ui.label} 需要布尔值`);
          answer[field.source.key] = fieldValue;
        } else if (field.source.type === "multiselect") {
          answer[field.source.key] = multiselectValues(field.source, fieldValue);
        } else {
          answer[field.source.key] = fieldValue as FormValue;
        }
        break;
      }

      case "number": {
        const fieldValue = raw[field.ui.id];
        if (fieldValue === undefined || (typeof fieldValue === "string" && fieldValue.trim() === "")) {
          if (field.ui.required) throw new FormAnswerError(`缺少字段 ${field.ui.label}`);
          continue;
        }
        const number = typeof fieldValue === "number" ? fieldValue : Number(String(fieldValue).trim());
        if (!Number.isFinite(number)) throw new FormAnswerError(`字段 ${field.ui.label} 需要数字`);
        if (field.source.type === "integer" && !Number.isInteger(number)) {
          throw new FormAnswerError(`字段 ${field.ui.label} 需要整数`);
        }
        if (field.source.type === "number" || field.source.type === "integer") {
          const minimum = numericBound(field.source.minimum);
          const maximum = numericBound(field.source.maximum);
          if (minimum !== undefined && number < minimum) {
            throw new FormAnswerError(`字段 ${field.ui.label} 小于最小值 ${minimum}`);
          }
          if (maximum !== undefined && number > maximum) {
            throw new FormAnswerError(`字段 ${field.ui.label} 大于最大值 ${maximum}`);
          }
        }
        answer[field.source.key] = number;
        break;
      }

      case "external": {
        if (raw[field.ui.id] !== true) {
          if (field.ui.required) throw new FormAnswerError(`请先完成外部步骤：${field.source.type === "external" ? field.source.url : ""}`);
          continue;
        }
        answer[field.source.key] = true;
        break;
      }
    }
  }

  return answer;
}

// 多选：一组选项值，`custom` 时混入自由文本
function multiselectValues(
  field: Extract<FormField, { type: "multiselect" }>,
  value: unknown,
): FormValue {
  if (!Array.isArray(value)) throw new FormAnswerError(`字段 ${field.title ?? field.key} 需要数组`);
  const values: string[] = [];
  for (const item of value) {
    if (typeof item !== "string") throw new FormAnswerError(`字段 ${field.title ?? field.key} 的选项需要字符串`);
    const known = field.options.some((option) => option.value === item);
    if (!known && !field.custom) {
      throw new FormAnswerError(`字段 ${field.title ?? field.key} 不在可选范围内`);
    }
    if (!values.includes(item)) values.push(item);
  }
  if (field.minItems !== undefined && values.length < field.minItems) {
    throw new FormAnswerError(`字段 ${field.title ?? field.key} 至少选择 ${field.minItems} 项`);
  }
  if (field.maxItems !== undefined && values.length > field.maxItems) {
    throw new FormAnswerError(`字段 ${field.title ?? field.key} 最多选择 ${field.maxItems} 项`);
  }
  if ((field.required ?? false) && values.length === 0) {
    throw new FormAnswerError(`缺少字段 ${field.title ?? field.key}`);
  }
  return values;
}

function buildConditionAnswer(
  mapped: MappedForm,
  raw: Record<string, unknown>,
): Record<string, unknown> {
  const answer: Record<string, unknown> = { ...mapped.hidden };
  for (const field of mapped.fields) {
    const value = raw[field.ui.id];
    if (value === undefined) continue;
    switch (field.mode) {
      case "direct":
        answer[field.source.key] = value;
        break;
      case "number": {
        const parsed = typeof value === "number" ? value : Number(String(value).trim());
        answer[field.source.key] = Number.isFinite(parsed) ? parsed : value;
        break;
      }
      case "external":
        if (value === true) answer[field.source.key] = true;
        break;
    }
  }
  return answer;
}

function isActive(field: FormField, answer: Record<string, unknown>): boolean {
  if (isHidden(field)) return false;
  const conditions = fieldWhen(field);
  if (!conditions || conditions.length === 0) return true;
  for (const condition of conditions) {
    const value = answer[condition.key];
    if (value === undefined) return false;
    if (condition.op === "eq") {
      if (Array.isArray(value)) {
        if (!value.includes(condition.value as never)) return false;
      } else if (value !== condition.value) {
        return false;
      }
    } else if (Array.isArray(value)) {
      if (value.includes(condition.value as never)) return false;
    } else if (value === condition.value) {
      return false;
    }
  }
  return true;
}

function validateString(field: Extract<FormField, { type: "string" }>, value: string): void {
  if (field.minLength !== undefined && value.length < field.minLength) {
    throw new FormAnswerError(`字段 ${field.title ?? field.key} 至少 ${field.minLength} 个字符`);
  }
  if (field.maxLength !== undefined && value.length > field.maxLength) {
    throw new FormAnswerError(`字段 ${field.title ?? field.key} 最多 ${field.maxLength} 个字符`);
  }
  if (field.pattern !== undefined) {
    try {
      if (!new RegExp(field.pattern).test(value)) {
        throw new FormAnswerError(`字段 ${field.title ?? field.key} 不符合格式`);
      }
    } catch {
      // 无效的 pattern 由服务端定义，忽略本地校验。
    }
  }
  if (field.format !== undefined) {
    const valid = {
      email: /^\S+@\S+\.\S+$/,
      uri: /\S/,
      date: /^\d{4}-\d{2}-\d{2}$/,
      "date-time": /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/,
    }[field.format];
    if (valid && !valid.test(value)) {
      throw new FormAnswerError(`字段 ${field.title ?? field.key} 不符合 ${field.format} 格式`);
    }
    if (field.format === "uri") {
      try {
        new URL(value);
      } catch {
        throw new FormAnswerError(`字段 ${field.title ?? field.key} 不是合法 URL`);
      }
    }
  }
  if (field.options && field.options.length > 0 && !field.custom) {
    if (!field.options.some((option) => option.value === value)) {
      throw new FormAnswerError(`字段 ${field.title ?? field.key} 不在可选范围内`);
    }
  }
}

function isHidden(field: FormField): boolean {
  return "hidden" in field && field.hidden === true;
}

type FormWhen = { key: string; op: "eq" | "neq"; value: string | number | boolean };

function fieldWhen(field: FormField): readonly FormWhen[] | undefined {
  return "when" in field ? (field.when as readonly FormWhen[] | undefined) : undefined;
}

function numericBound(value: number | "Infinity" | "-Infinity" | "NaN" | undefined): number | undefined {
  if (typeof value === "number") return value;
  if (value === "Infinity") return Number.POSITIVE_INFINITY;
  if (value === "-Infinity") return Number.NEGATIVE_INFINITY;
  return undefined;
}
