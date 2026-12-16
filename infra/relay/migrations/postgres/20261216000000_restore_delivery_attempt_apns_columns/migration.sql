-- 20260814045912 renamed these columns, but the relay schema writes the APNs names again.
-- Rename back only where that migration ran, so fresh databases are untouched.
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'relay_delivery_attempts' AND column_name = 'delivery_status') THEN
    ALTER TABLE "relay_delivery_attempts" RENAME COLUMN "delivery_status" TO "apns_status";
  END IF;
  IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'relay_delivery_attempts' AND column_name = 'delivery_reason') THEN
    ALTER TABLE "relay_delivery_attempts" RENAME COLUMN "delivery_reason" TO "apns_reason";
  END IF;
  IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'relay_delivery_attempts' AND column_name = 'provider_message_id') THEN
    ALTER TABLE "relay_delivery_attempts" RENAME COLUMN "provider_message_id" TO "apns_id";
  END IF;
END $$;
