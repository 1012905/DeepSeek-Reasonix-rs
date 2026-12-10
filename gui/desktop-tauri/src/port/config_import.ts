/** One install on this machine an import could read from. */
export interface ConfigImportSource {
  path: string;
}

/** The installs the kernel detected; an empty list is an answer, not a failure. */
export interface ConfigImportSources {
  sources: ConfigImportSource[];
}

/** What one category of a source holds: a count and the entry names, never a value. */
export interface ConfigImportPlanCategory {
  category: string;
  entries: number;
  items: string[];
}

/** What a source would bring in, read without writing anything. */
export interface ConfigImportPlan {
  source: string;
  entries: number;
  categories: ConfigImportPlanCategory[];
}

/** One entry's fate: a name and which of the three outcomes it met. */
export interface ConfigImportOutcome {
  category: string;
  rel: string;
  outcome: string;
}

export interface ConfigImportResultCategory {
  category: string;
  imported: number;
  skipped: number;
  failed: number;
}

/** What the run did, per category and per entry. No key value is ever carried. */
export interface ConfigImportResult {
  source: string;
  backup: boolean;
  imported: number;
  skipped: number;
  failed: number;
  categories: ConfigImportResultCategory[];
  items: ConfigImportOutcome[];
}
