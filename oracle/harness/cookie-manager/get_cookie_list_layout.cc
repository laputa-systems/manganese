// Compile against the pinned Chromium 156 generated Mojo headers.
#include <cstddef>
#include "services/network/public/mojom/cookie_manager.mojom-shared.h"
#include "services/network/public/mojom/cookie_manager.mojom-params-data.h"

using namespace network::mojom::internal;
static_assert(sizeof(CookieManager_GetCookieList_Params_Data) == 32);
static_assert(offsetof(CookieManager_GetCookieList_Params_Data, url) == 8);
static_assert(offsetof(CookieManager_GetCookieList_Params_Data, cookie_options) == 16);
static_assert(offsetof(CookieManager_GetCookieList_Params_Data, cookie_partition_key_collection) == 24);
static_assert(sizeof(CookieOptions_Data) == 24);
static_assert(offsetof(CookieOptions_Data, same_site_cookie_context) == 16);
static_assert(sizeof(CookieSameSiteContext_Data) == 32);
static_assert(offsetof(CookieSameSiteContext_Data, context) == 8);
static_assert(offsetof(CookieSameSiteContext_Data, schemeful_context) == 12);
static_assert(offsetof(CookieSameSiteContext_Data, metadata) == 16);
static_assert(offsetof(CookieSameSiteContext_Data, schemeful_metadata) == 24);
static_assert(sizeof(CookieSameSiteContextMetadata_Data) == 16);
static_assert(sizeof(CookiePartitionKeyCollection_Data) == 24);
static_assert(offsetof(CookiePartitionKeyCollection_Data, keys) == 16);
static_assert(sizeof(url::mojom::internal::Url_Data) == 16);
static_assert(offsetof(url::mojom::internal::Url_Data, url) == 8);
static_assert(sizeof(CookieManager_GetCookieList_ResponseParams_Data) == 24);
static_assert(offsetof(CookieManager_GetCookieList_ResponseParams_Data, cookies) == 8);
static_assert(offsetof(CookieManager_GetCookieList_ResponseParams_Data, excluded_cookies) == 16);
static_assert(sizeof(CookieWithAccessResult_Data) == 24);
static_assert(sizeof(CookieAccessResult_Data) == 32);
static_assert(sizeof(CookieInclusionStatus_Data) == 32);
