import React from "react";
import { SupplierRequestScreen } from "./request-quotation";

// Unlisted / admin-review orders share form fields, never the quotation action.
export default function RequestOrder() {
  return <SupplierRequestScreen orderOnly />;
}
