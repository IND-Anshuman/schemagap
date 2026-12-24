import os

SECRET_KEY = "only-for-this-example"
INSTALLED_APPS = ["shop"]
USE_TZ = True
DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"
# The address is fixed on purpose. schemagap must replace it without help.
DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.postgresql",
        "HOST": "db.example.invalid",
        "NAME": "shop",
        "USER": "shop",
        "PASSWORD": "shop",
        "OPTIONS": {"sslmode": "require", "server_side_binding": os.environ.get("SERVER_SIDE_BINDING") == "1"},
    }
}
