CREATE TABLE public.fixture_owner(k int PRIMARY KEY);
CREATE TABLE public.fixture_left(k int CONSTRAINT shared_timing REFERENCES public.fixture_owner(k) DEFERRABLE INITIALLY IMMEDIATE);
CREATE TABLE public.fixture_right(k int CONSTRAINT shared_timing REFERENCES public.fixture_owner(k) DEFERRABLE INITIALLY DEFERRED);
