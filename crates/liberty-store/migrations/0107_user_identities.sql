-- Operator-provisioned identities. No automatic linking by email or grant
-- creation. Human review: identity ownership and concurrent provisioning.
CREATE TABLE public.user_identities (
  issuer text COLLATE "C" NOT NULL
    CHECK (octet_length(issuer) BETWEEN 1 AND 1024 AND issuer LIKE 'https://%'),
  subject text COLLATE "C" NOT NULL
    CHECK (octet_length(subject) BETWEEN 1 AND 255
      AND subject = btrim(subject) AND subject !~ '[^ -~]'),
  user_id text COLLATE "C" NOT NULL REFERENCES public.users(user_id) ON DELETE CASCADE,
  PRIMARY KEY (issuer, subject),
  UNIQUE (user_id, issuer)
);
