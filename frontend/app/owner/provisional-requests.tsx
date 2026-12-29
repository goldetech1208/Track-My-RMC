import React, { useCallback, useState } from "react";
import { Pressable, ScrollView, View } from "react-native";
import { useFocusEffect, useLocalSearchParams } from "expo-router";
import { apiPost } from "@/src/api/client";
import { useAuth } from "@/src/auth/AuthContext";
import { useGet } from "@/src/hooks/useApi";
import { AppText } from "@/src/components/ui/AppText";
import { Button } from "@/src/components/ui/Button";
import { Input } from "@/src/components/ui/Input";
import { OwnerFrame, OwnerGlass, useOwnerBottomSpace, useOwnerPalette } from "@/src/owner/OwnerUI";

type PrivatePrice = { rate_per_m3: string; gst_rate: string; transport_amount: string; pumping_amount: string };
const emptyPrice = { rate_per_m3: "", gst_rate: "", transport_amount: "0", pumping_amount: "0" };
type Request = { id: string; status: string; private_price?: PrivatePrice | null; plant_name: string; site_name: string; address: string; contact: string; mobile: string;
  grade: string; quantity: string; date: string; time: string; pump_required: boolean; notes: string;
  plant_response: string | null; expires_at: string };

export default function ProvisionalRequests() {
  const { token } = useAuth();
  const p = useOwnerPalette();
  const bottom = useOwnerBottomSpace();
  const { plantId } = useLocalSearchParams<{ plantId?: string }>();
  const { data, loading, error, refetch } = useGet<{ requests: Request[] }>(
    plantId ? `/owner/provisional-requests?plant_id=${encodeURIComponent(plantId)}` : "/owner/provisional-requests",
  );
  const [selected, setSelected] = useState<string | null>(null);
  const [message, setMessage] = useState("");
  const [price, setPrice] = useState<PrivatePrice>(emptyPrice);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState("");
  useFocusEffect(useCallback(() => { void refetch(); }, [refetch]));
  const respond = async () => {
    if (!token || !selected || busy) return;
    setBusy(true); setFailure("");
    try {
      const request = data?.requests.find(item => item.id === selected);
      await apiPost(`/owner/provisional-requests/${selected}/respond`, token, {
        message,
        ...(request?.status === "PENDING_PRICING" && price.rate_per_m3.trim() ? { private_price: price } : {}),
      });
      setSelected(null); setMessage(""); await refetch();
    } catch (e: any) { setFailure(e.detail || "Could not send the response"); }
    finally { setBusy(false); }
  };
  return <OwnerFrame title="Order requests" subtitle="Review direct orders and agree private prices before confirmation">
    <ScrollView contentContainerStyle={{ padding: 16, paddingBottom: bottom, gap: 12 }}>
      {loading && !data ? <AppText>Loading requests…</AppText> : null}
      {error ? <View style={{ gap: 8 }}><AppText>{error}</AppText><Button label="Retry" onPress={refetch} /></View> : null}
      {!loading && !error && !data?.requests.length ? <AppText>No open order requests.</AppText> : null}
      {data?.requests.map((request) => <OwnerGlass key={request.id} style={{ padding: 16, gap: 8 }}>
        <AppText variant="heading">{request.plant_name} · {request.grade} · {request.quantity} m³</AppText>
        <AppText variant="caption">{request.status === "PENDING_PRICING" ? "DIRECT ORDER · PRICE PENDING" : "PROVISIONAL · KYC PENDING"} · {request.date} {request.time} · Pump {request.pump_required ? "required" : "not required"}</AppText>
        <AppText>{request.site_name} · {request.address}</AppText>
        <AppText variant="caption">Site contact: {request.contact} · {request.mobile}</AppText>
        {request.notes ? <AppText variant="caption">Notes: {request.notes}</AppText> : null}
        {request.plant_response ? <AppText variant="caption">Your response: {request.plant_response}</AppText> : null}
        {selected === request.id ? <View style={{ gap: 8 }}>
          <Input label="Private response to customer" value={message} onChangeText={setMessage} placeholder="Discuss delivery and payment terms" />
          {request.status === "PENDING_PRICING" ? <View style={{ gap: 8 }}>
            <AppText variant="caption">Optional private price. Only this customer can review and confirm it; it does not publish a plant rate.</AppText>
            <Input label="Agreed concrete rate (₹/m³)" value={price.rate_per_m3} onChangeText={value => setPrice(old => ({ ...old, rate_per_m3: value }))} />
            <Input label="GST (%)" value={price.gst_rate} onChangeText={value => setPrice(old => ({ ...old, gst_rate: value }))} />
            <Input label="Total transport (₹)" value={price.transport_amount} onChangeText={value => setPrice(old => ({ ...old, transport_amount: value }))} />
            <Input label="Total pumping (₹)" value={price.pumping_amount} onChangeText={value => setPrice(old => ({ ...old, pumping_amount: value }))} />
          </View> : null}
          {failure ? <AppText color={p.text}>{failure}</AppText> : null}
          <Button label="Send response" onPress={respond} loading={busy} disabled={busy || !message.trim()} />
          <Button label="Cancel" variant="outline" onPress={() => { setSelected(null); setFailure(""); }} />
        </View> : <Pressable accessibilityRole="button" onPress={() => { setSelected(request.id); setMessage(request.plant_response || ""); setPrice(request.private_price || emptyPrice); setFailure(""); }}>
          <AppText color={p.accent}>Respond to request</AppText>
        </Pressable>}
      </OwnerGlass>)}
    </ScrollView>
  </OwnerFrame>;
}
