"use strict";
(() => {
  const params=new URLSearchParams(location.search);
  const message={type:'sam-sharepoint-code',code:params.get('code'),state:params.get('state'),error:params.get('error_description')||params.get('error')};
  history.replaceState(null,'',location.pathname);
  if(window.opener){window.opener.postMessage(message,location.origin);window.close();}
})();
