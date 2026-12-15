import type { VerificationStatus } from "../types";
import { getVerificationMeta, gradeTone } from "../utils";

export function RoleBadge({ role }: { role?: string }) {
  if (!role || role === "player") return null;
  return <span className={`role-badge role-${role}`}>{role}</span>;
}

export function VerificationBadge({ status }: { status: VerificationStatus }) {
  const meta = getVerificationMeta(status);
  return (
    <span className={`verif-badge verif-${meta.tone}`} title={meta.title}>
      {meta.label}
    </span>
  );
}

export function GradeBadge({ grade }: { grade: string }) {
  return <span className={`grade-badge grade-${gradeTone(grade)}`}>{grade}</span>;
}

export function CountryChip({ code }: { code: string }) {
  const clean = (code || "XX").toUpperCase();
  return <span className="country-chip">{clean}</span>;
}
